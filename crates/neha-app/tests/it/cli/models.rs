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
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    drop(server);
    let port = space_port(&url);
    std::fs::write(
        deployed_space_home(&home, &credential).join("config.toml"),
        format!("[catalog]\nurl = \"{catalog_url}\"\nrefresh_hours = 0\n"),
    )
    .unwrap();
    let (server, _url, _invite) = serve_on(&home, port);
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
