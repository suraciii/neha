//! Model selection, thinking and provider retirement CLI flows.

use super::*;
use std::path::Path;

#[test]
fn the_admin_changes_the_default_model_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--model",
            "beta",
        ],
    );
    let id_of = |listing: &str, name: &str| -> String {
        listing
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some(name))
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or_else(|| panic!("no Model {name} in:\n{listing}"))
            .to_owned()
    };
    let default_lines = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };

    let listed = run(&home, &credential, &["model", "list"]);
    let alpha = id_of(&listed, "alpha");
    let beta = id_of(&listed, "beta");
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "{listed}");
    assert!(defaults[0].starts_with(&alpha), "{listed}");

    // The Admin moves the Space's default to the other Model.
    let changed = run(&home, &credential, &["model", "default", &beta]);
    assert!(changed.contains(&beta), "{changed}");
    assert!(changed.contains("beta"), "{changed}");
    let listed = run(&home, &credential, &["model", "list"]);
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "one Model stays default:\n{listed}");
    assert!(defaults[0].starts_with(&beta), "{listed}");
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with(&alpha) && !line.contains("default")),
        "the other Model is still offered:\n{listed}"
    );

    // A Model this Space does not offer cannot become the default.
    let missing = neha::id::Id::new().to_string();
    let refused = cli(&home, &credential, &["model", "default", &missing]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Model"), "{stderr}");

    // The default replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(
        super::space_port(&restarted_url),
        super::space_port(&url),
        "the Space restarts on its own port"
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "the replay holds one default:\n{listed}");
    assert!(defaults[0].starts_with(&beta), "{listed}");
}

#[test]
fn a_bot_owner_resets_its_model_and_thinking_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let model = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("alpha"))
        .map(first_word)
        .expect("the Model is listed");
    let created = run(
        &home,
        &credential,
        &[
            "bot",
            "create",
            "Scout",
            "--model",
            &model,
            "--thinking",
            "low",
        ],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains(&format!("model: {model}")), "{shown}");
    assert!(shown.contains("thinking: low"), "{shown}");

    // A reset and a choice at once is refused.
    let refused = cli(
        &home,
        &credential,
        &["bot", "set", &bot, "--model", &model, "--reset-model"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("resets or chooses its Model"), "{stderr}");

    // Each reset restores one Space default and leaves the other choice.
    let reset = run(&home, &credential, &["bot", "set", &bot, "--reset-model"]);
    assert!(reset.contains("model: Space default"), "{reset}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("model:"),
        "the Model reset applies:\n{shown}"
    );
    assert!(shown.contains("thinking: low"), "{shown}");

    let reset = run(
        &home,
        &credential,
        &["bot", "set", &bot, "--reset-thinking"],
    );
    assert!(reset.contains("thinking: Space default"), "{reset}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("thinking:"),
        "the level reset applies:\n{shown}"
    );

    // Neither reset flag alone is a change the CLI accepts.
    let empty = cli(&home, &credential, &["bot", "set", &bot]);
    assert!(!empty.status.success());
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(stderr.contains("--reset-model"), "{stderr}");

    // The resets replay from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(
        super::space_port(&restarted_url),
        super::space_port(&url),
        "the Space restarts on its own port"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("model:"),
        "the Model reset replays:\n{shown}"
    );
    assert!(
        !shown.contains("thinking:"),
        "the level reset replays:\n{shown}"
    );
}

#[test]
fn a_provider_whose_default_cannot_think_leaves_the_bot_to_its_next_request() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "thinker",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let thinker = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("thinker"))
        .map(first_word)
        .expect("thinker is listed");
    let defaults = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };
    let before = defaults(&listed);
    assert_eq!(before.len(), 1, "{listed}");
    assert!(before[0].starts_with(&thinker), "{listed}");

    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--thinking", "high"],
    );
    let bot = first_word(&field(&created, "Created Bot "));

    // Connecting another Provider leaves the Space's default where it was.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:2/v1",
            "--model",
            "plain",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let plain = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("plain"))
        .map(first_word)
        .expect("plain is listed");
    let after = defaults(&listed);
    assert_eq!(after.len(), 1, "{listed}");
    assert!(
        after[0].starts_with(&thinker),
        "connecting moved the default:\n{listed}"
    );

    // Choosing the Model that cannot think as the default leaves the Bot's
    // own `high` in place, so its next request is refused.
    run(&home, &credential, &["model", "default", "plain"]);
    let listed = run(&home, &credential, &["model", "list"]);
    let after = defaults(&listed);
    assert_eq!(after.len(), 1, "{listed}");
    assert!(
        after[0].starts_with(&plain),
        "the default did not move:\n{listed}"
    );

    // The Bot keeps its level, and its next message is refused.
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("thinking: high"), "{shown}");
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "hello"],
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&sent.stdout),
        String::from_utf8_lossy(&sent.stderr)
    );
    assert!(said.contains("cannot think"), "{said}");

    // Giving up the level leaves the Bot runnable on the new default.
    run(
        &home,
        &credential,
        &["bot", "set", &bot, "--reset-thinking"],
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(!shown.contains("thinking:"), "{shown}");

    drop(server);
}

#[test]
fn a_named_provider_refresh_keeps_its_models_and_the_bots_choice() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (endpoint, _served) = models_endpoint(r#"[{"id":"survivor"}]"#);

    // A thinking Model the Bot picks explicitly. The endpoint lists a different
    // Model, so a refresh that wrongly discovers would retire this one.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &endpoint,
            "--model",
            "thinker",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let thinker = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("thinker"))
        .map(first_word)
        .expect("thinker is listed");
    let created = run(
        &home,
        &credential,
        &[
            "bot",
            "create",
            "Scout",
            "--model",
            &thinker,
            "--thinking",
            "high",
        ],
    );
    let bot = first_word(&field(&created, "Created Bot "));

    // Another Provider is added, then its non-thinking Model is made the
    // default, so the Bot no longer inherits it but would after its own Model
    // retired.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "plain",
        ],
    );
    let defaults = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };
    run(&home, &credential, &["model", "default", "plain"]);
    let listed = run(&home, &credential, &["model", "list"]);
    let plain = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("plain"))
        .map(first_word)
        .expect("plain is listed");
    let before = defaults(&listed);
    assert_eq!(before.len(), 1, "{listed}");
    assert!(before[0].starts_with(&plain), "{listed}");

    // A Named Provider refreshes its declarations without calling `/models`.
    let providers = run(&home, &credential, &["provider", "list"]);
    let provider = providers
        .lines()
        .find(|line| line.contains(&endpoint))
        .map(first_word)
        .expect("the first Provider is listed");
    run(&home, &credential, &["provider", "refresh", &provider]);
    let listed = run(&home, &credential, &["model", "list"]);
    assert!(listed.contains("thinker"), "{listed}");
    assert!(!listed.contains("survivor"), "{listed}");
    assert_eq!(defaults(&listed), before, "the default stays");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("model: {thinker}")),
        "the choice stays:\n{shown}"
    );
    assert!(shown.contains("thinking: high"), "{shown}");

    drop(server);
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
async fn provider_preview_and_discovery_need_no_write_and_old_flags_override() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (endpoint, _served) = models_endpoint(r#"[{"id":"discovered"}]"#);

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

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:6/v1",
            "--model",
            "old-flags",
            "--context-limit",
            "64000",
            "--max-output",
            "1234",
            "--no-images",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let old = model_row(&listed, "old-flags");
    assert!(old.contains("context 64000  max output 1234"), "{old}");
    assert!(old.contains("no images"), "{old}");
    assert!(old.contains("thinks ("), "{old}");
    assert!(old.contains("source fallback"), "{old}");
    assert!(old.contains("metadata unavailable"), "{old}");
    assert!(old.contains("  custom  "), "{old}");

    drop(server);
}

#[test]
fn provider_and_model_lists_mark_paused_and_disabled_rows() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--model",
            "beta",
        ],
    );
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:2/v1",
            "--model",
            "gamma",
        ],
    );

    // A paused Model is marked disabled and claims no custom override.
    run(&home, &credential, &["model", "disable", "beta"]);
    let listed = run(&home, &credential, &["model", "list"]);
    let beta = model_row(&listed, "beta");
    assert!(beta.contains("disabled"), "{beta}");
    assert!(
        !beta.contains("custom"),
        "a pause is not a custom override: {beta}"
    );

    // Resuming it clears the pause instead of keeping a redundant override.
    run(&home, &credential, &["model", "enable", "beta"]);
    let listed = run(&home, &credential, &["model", "list"]);
    let beta = model_row(&listed, "beta");
    assert!(!beta.contains("disabled"), "the Model resumes: {beta}");
    assert!(
        !beta.contains("custom"),
        "resuming leaves no override: {beta}"
    );

    // The second Provider can be renamed and paused without moving the default.
    let providers = run(&home, &credential, &["provider", "list"]);
    let second = providers
        .lines()
        .find(|line| line.contains("http://127.0.0.1:2/v1"))
        .map(first_word)
        .unwrap_or_else(|| panic!("the second Provider is listed:\n{providers}"));
    run(
        &home,
        &credential,
        &["provider", "edit", &second, "--name", "Backup"],
    );
    run(&home, &credential, &["provider", "disable", &second]);
    let providers = run(&home, &credential, &["provider", "list"]);
    let backup = providers
        .lines()
        .find(|line| line.starts_with(&second))
        .unwrap_or_else(|| panic!("the paused Provider is listed:\n{providers}"));
    assert!(backup.contains("Backup"), "the name is printed: {backup}");
    assert!(backup.contains("paused"), "the pause is printed: {backup}");
    assert_eq!(
        backup.split_whitespace().nth(2),
        Some("Backup"),
        "the name has its own column: {backup}"
    );
    assert_eq!(
        backup.split_whitespace().nth(3),
        Some("-"),
        "a custom Provider names no vendor: {backup}"
    );

    // Enabling it clears the pause marker.
    run(&home, &credential, &["provider", "enable", &second]);
    let providers = run(&home, &credential, &["provider", "list"]);
    let backup = providers
        .lines()
        .find(|line| line.starts_with(&second))
        .unwrap_or_else(|| panic!("the enabled Provider is listed:\n{providers}"));
    assert!(backup.contains("Backup"), "{backup}");
    assert!(!backup.contains("paused"), "the Provider resumes: {backup}");

    drop(server);
}

#[test]
fn a_provider_test_reports_the_connection_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (endpoint, _served) = models_endpoint(r#"[{"id":"alpha"},{"id":"beta"}]"#);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &endpoint,
            "--model",
            "alpha",
        ],
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    let provider = providers
        .lines()
        .find(|line| line.contains(&endpoint))
        .map(first_word)
        .unwrap_or_else(|| panic!("the Provider is listed:\n{providers}"));

    let tested = run(&home, &credential, &["provider", "test", &provider]);
    assert!(
        tested.contains(&format!("Provider {provider}: ok")),
        "the test succeeds: {tested}"
    );
    assert!(
        tested.contains("2 Models"),
        "the test counts the endpoint's listing: {tested}"
    );
    assert!(tested.contains(" ms"), "the test reports latency: {tested}");

    // An unreachable address is reported by kind and exits non-zero, so a
    // script can tell a failed test from a successful one.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "not-a-url",
            "--model",
            "plain",
        ],
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    let unreachable = providers
        .lines()
        .find(|line| line.contains("not-a-url"))
        .map(first_word)
        .unwrap_or_else(|| panic!("the second Provider is listed:\n{providers}"));
    let refused = cli(&home, &credential, &["provider", "test", &unreachable]);
    assert!(!refused.status.success(), "a failed test exits non-zero");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("network"),
        "the error kind is printed: {stderr}"
    );
    assert!(
        stderr.contains("not valid"),
        "the Space's message is printed: {stderr}"
    );

    drop(server);
}

#[test]
fn a_provider_takes_a_name_when_it_is_created_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--name",
            "Atlas",
        ],
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    let added = providers
        .lines()
        .find(|line| line.contains("http://127.0.0.1:1/v1"))
        .unwrap_or_else(|| panic!("the named Provider is listed:\n{providers}"));
    assert!(
        added.contains("Atlas"),
        "the created name is printed: {added}"
    );
    assert_eq!(
        added.split_whitespace().nth(2),
        Some("Atlas"),
        "the name has its own column: {added}"
    );

    // A catalog connection takes its name too, without asking the endpoint.
    run(
        &home,
        &credential,
        &[
            "provider",
            "connect",
            "openai",
            "--base-url",
            "http://127.0.0.1:2/v1",
            "--name",
            "Primary",
        ],
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    let connected = providers
        .lines()
        .find(|line| line.contains("http://127.0.0.1:2/v1"))
        .unwrap_or_else(|| panic!("the catalog Provider is listed:\n{providers}"));
    assert!(connected.contains("Primary"), "{connected}");

    // The creation names replay from the record.
    let port = space_port(&url);
    drop(server);
    let (_server, _restarted_url, _invite) = serve_on(&home, port);
    let providers = run(&home, &credential, &["provider", "list"]);
    assert!(
        providers.lines().any(|line| {
            line.contains("http://127.0.0.1:1/v1")
                && line.split_whitespace().nth(2) == Some("Atlas")
        }),
        "the custom Provider keeps its creation name:\n{providers}"
    );
    assert!(
        providers.lines().any(|line| {
            line.contains("http://127.0.0.1:2/v1")
                && line.split_whitespace().nth(2) == Some("Primary")
        }),
        "the catalog Provider keeps its creation name:\n{providers}"
    );
}

#[test]
fn the_cli_edits_a_model_list_and_changes_several_states_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--model",
            "slow",
            "--model",
            "third",
        ],
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    let provider = providers
        .lines()
        .find(|line| line.contains("http://127.0.0.1:1/v1"))
        .map(first_word)
        .unwrap_or_else(|| panic!("the Provider is listed:\n{providers}"));

    // One edit renames the Provider and changes its Model list.
    let edited = run(
        &home,
        &credential,
        &[
            "provider",
            "edit",
            &provider,
            "--name",
            "Atlas",
            "--add-model",
            "gamma",
            "--remove-model",
            "slow",
        ],
    );
    assert!(edited.contains(&provider), "{edited}");
    let mine = run(&home, &credential, &["model", "list"]);
    let alpha = first_word(model_row(&mine, "alpha"));
    let third = first_word(model_row(&mine, "third"));
    let gamma = first_word(model_row(&mine, "gamma"));
    assert!(
        !mine
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some("slow")),
        "the removed Model is gone:\n{mine}"
    );
    let providers = run(&home, &credential, &["provider", "list"]);
    assert!(
        providers
            .lines()
            .any(|line| line.starts_with(&provider) && line.contains("Atlas")),
        "the rename landed with the list edit:\n{providers}"
    );

    // Two Models change state in one command.
    run(
        &home,
        &credential,
        &[
            "model",
            "set-enabled",
            "--provider",
            &provider,
            "--model",
            &third,
            "--model",
            &gamma,
            "--disable",
        ],
    );
    let mine = run(&home, &credential, &["model", "list"]);
    assert!(model_row(&mine, "third").contains("disabled"));
    assert!(model_row(&mine, "gamma").contains("disabled"));
    assert!(
        !model_row(&mine, "alpha").contains("disabled"),
        "the default stays enabled"
    );

    // Resuming clears both pauses.
    run(
        &home,
        &credential,
        &[
            "model",
            "set-enabled",
            "--provider",
            &provider,
            "--model",
            &third,
            "--model",
            &gamma,
            "--enable",
        ],
    );
    let mine = run(&home, &credential, &["model", "list"]);
    assert!(!model_row(&mine, "third").contains("disabled"));
    assert!(!model_row(&mine, "gamma").contains("disabled"));

    // The default Model is reported kept instead of being paused.
    let kept = run(
        &home,
        &credential,
        &[
            "model",
            "set-enabled",
            "--provider",
            &provider,
            "--model",
            &alpha,
            "--disable",
        ],
    );
    assert!(kept.contains("Kept the Space's default"), "{kept}");
    let mine = run(&home, &credential, &["model", "list"]);
    assert!(!model_row(&mine, "alpha").contains("disabled"));

    drop(server);
}
