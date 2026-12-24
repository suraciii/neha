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
            "standing_work_paused": false,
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

/// Serves the small catalog the metadata CLI tests resolve against.
async fn fake_catalog() -> (String, tokio::task::JoinHandle<()>) {
    let body = serde_json::json!({
        "fake": {
            "id": "fake",
            "name": "Fake",
            "npm": "@ai-sdk/openai-compatible",
            "api": "http://127.0.0.1:9/v1",
            "env": ["FAKE_KEY"],
            "models": {
                "catalog-tool": {
                    "id": "catalog-tool",
                    "name": "Catalog Tool",
                    "reasoning": true,
                    "reasoning_options": [{"type": "effort", "values": ["low", "high"]}],
                    "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "tool_call": true,
                    "limit": {"context": 1000, "output": 100},
                    "release_date": "2026-01-01",
                },
                "catalog-plain": {
                    "id": "catalog-plain",
                    "name": "Catalog Plain",
                    "status": "deprecated",
                    "tool_call": false,
                    "attachment": false,
                    "limit": {"context": 1500, "output": 150},
                    "release_date": "2025-01-01",
                },
            },
        },
    });
    let app = Router::new().route(
        "/api.json",
        get(move || {
            let body = body.clone();
            async move { axum::Json(body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/api.json"), task)
}

/// Reads the record cursor directly, so a read-only CLI command proves it wrote nothing.
async fn record_last_seq(home: &Path, credential: &Path) -> i64 {
    use sqlx::Connection as _;

    let database = deployed_space_home(home, credential)
        .join("db")
        .join("neha.sqlite3");
    let mut connection = sqlx::SqliteConnection::connect(database.to_string_lossy().as_ref())
        .await
        .unwrap();
    let value: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    value.parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_previews_are_read_only_and_sparse_model_edits_keep_inheritance() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (catalog_url, catalog_task) = fake_catalog().await;
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    drop(server);
    std::fs::write(
        deployed_space_home(&home, &credential).join("config.toml"),
        format!("[catalog]\nurl = \"{catalog_url}\"\nrefresh_hours = 0\n"),
    )
    .unwrap();
    let (server, restarted_url, _invite) = serve(&home);
    super::repoint_credential_origin(
        &credential,
        &super::canonical_local_origin(&home, &restarted_url),
    );
    run(&home, &credential, &["catalog", "refresh"]);

    // Establish the first socket session so the initial Neha offer lands
    // before measuring that `provider preview` writes nothing to the Record.
    let _ = run(&home, &credential, &["bot", "list"]);
    let before = record_last_seq(&home, &credential).await;
    let shown = run(&home, &credential, &["catalog", "show", "fake"]);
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
    assert_eq!(
        record_last_seq(&home, &credential).await,
        before,
        "catalog show writes nothing"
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
    assert_eq!(
        record_last_seq(&home, &credential).await,
        before,
        "provider preview writes nothing"
    );

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:8/v1",
            "--metadata-vendor",
            "fake",
            "--model",
            "catalog-tool",
            "--model",
            "catalog-plain",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("context 1000  max output 100"), "{tool}");
    assert!(tool.contains("  images  "), "{tool}");
    assert!(tool.contains("thinks (off,low=low,high=high)"), "{tool}");
    assert!(tool.contains("source catalog"), "{tool}");
    assert!(tool.contains("display_name Catalog Tool"), "{tool}");
    assert!(tool.contains("  default"), "{tool}");
    assert!(
        !tool.contains("custom"),
        "empty declarations inherit: {tool}"
    );
    assert!(model_row(&listed, "catalog-plain").contains("deprecated"));
    let model = first_word(tool);

    let empty = cli(&home, &credential, &["model", "set", "catalog-tool"]);
    assert!(!empty.status.success());
    assert!(
        String::from_utf8_lossy(&empty.stderr).contains("at least one field"),
        "{}",
        String::from_utf8_lossy(&empty.stderr)
    );

    run(
        &home,
        &credential,
        &["model", "set", "catalog-tool", "--context-limit", "4321"],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("context 4321  max output 100"), "{tool}");
    assert!(tool.contains("  custom  "), "{tool}");

    run(
        &home,
        &credential,
        &[
            "model",
            "set",
            "catalog-tool",
            "--level",
            "low=minimal",
            "--level",
            "high=xhigh",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    assert!(
        model_row(&listed, "catalog-tool").contains("thinks (low=minimal,high=xhigh)"),
        "{listed}"
    );

    run(
        &home,
        &credential,
        &["model", "reset", "catalog-tool", "--field", "context_limit"],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("context 1000  max output 100"), "{tool}");
    assert!(
        tool.contains("low=minimal"),
        "the thinking override survives: {tool}"
    );
    assert!(tool.contains("  custom  "), "{tool}");

    run(
        &home,
        &credential,
        &["model", "reset", "catalog-tool", "--field", "thinking"],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("thinks (off,low=low,high=high)"), "{tool}");
    assert!(!tool.contains("custom"), "{tool}");

    run(
        &home,
        &credential,
        &["model", "set", "catalog-tool", "--no-thinking"],
    );
    assert!(
        model_row(&run(&home, &credential, &["model", "list"]), "catalog-tool")
            .contains("no thinking")
    );
    run(&home, &credential, &["model", "reset", "catalog-tool"]);
    let listed = run(&home, &credential, &["model", "list"]);
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("thinks (off,low=low,high=high)"), "{tool}");
    assert!(!tool.contains("custom"), "{tool}");

    let default = run(&home, &credential, &["model", "default", "catalog-tool"]);
    assert!(
        default.contains(&format!("{model} (catalog-tool)")),
        "{default}"
    );

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:7/v1",
            "--model",
            "catalog-tool",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let duplicate = listed
        .lines()
        .find(|line| {
            line.split_whitespace().nth(1) == Some("catalog-tool") && first_word(line) != model
        })
        .map(first_word)
        .expect("the second Provider adds another catalog-tool");
    let ambiguous = cli(&home, &credential, &["model", "default", "catalog-tool"]);
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(stderr.contains("ambiguous"), "{stderr}");
    assert!(stderr.contains(&model), "{stderr}");
    assert!(stderr.contains(&duplicate), "{stderr}");
    let default = run(&home, &credential, &["model", "default", &model]);
    assert!(
        default.contains(&format!("{model} (catalog-tool)")),
        "{default}"
    );

    catalog_task.abort();
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_preview_and_discovery_need_no_write_and_old_flags_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (endpoint, _served) = models_endpoint(r#"[{"id":"discovered"}]"#);

    // Establish the first socket session so the initial Neha offer lands
    // before measuring that `provider preview` writes nothing to the Record.
    let _ = run(&home, &credential, &["bot", "list"]);
    let before = record_last_seq(&home, &credential).await;
    let preview = run(
        &home,
        &credential,
        &[
            "provider",
            "preview",
            "--base-url",
            &endpoint,
            "--discover",
            "--default-thinking",
            "low",
        ],
    );
    assert!(preview.contains("Discovery: discover"), "{preview}");
    assert!(preview.contains("discovered"), "{preview}");
    assert!(preview.contains("source discovered"), "{preview}");
    assert!(
        preview.contains("Default thinking: low (runs at none)"),
        "{preview}"
    );
    assert_eq!(
        record_last_seq(&home, &credential).await,
        before,
        "a keyless discovery preview writes nothing"
    );

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &endpoint,
            "--discover",
            "--select",
            "discovered",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let discovered = model_row(&listed, "discovered");
    assert!(
        discovered.contains("context 128000  max output 8192"),
        "{discovered}"
    );
    assert!(discovered.contains("source discovered"), "{discovered}");
    assert!(!discovered.contains("custom"), "{discovered}");

    // The retired Model capability flags are refused by the parser instead
    // of silently writing sparse overrides.
    for extra in [
        vec!["--context-limit", "64000"],
        vec!["--max-output", "1234"],
        vec!["--no-images"],
        vec!["--no-tools"],
        vec!["--thinks"],
    ] {
        let mut arguments = vec![
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:6/v1",
            "--model",
            "old-flags",
        ];
        arguments.extend(extra.iter().copied());
        let refused = cli(&home, &credential, &arguments);
        assert!(
            !refused.status.success(),
            "the retired flag {extra:?} is refused"
        );
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains(extra[0]),
            "the refusal names {}: {stderr}",
            extra[0]
        );
    }
    assert!(
        !run(&home, &credential, &["model", "list"]).contains("old-flags"),
        "a refused Provider add records no Model"
    );

    drop(server);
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
