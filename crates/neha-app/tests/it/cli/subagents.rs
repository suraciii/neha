//! `neha subagent list` and `show` through the built binary.

use super::*;

/// A fake Provider that lets the parent spawn one Subagent and fails it.
///
/// The answer reads the request's last Message, so the parent's continuation
/// and the child's own request each get their reply whichever arrives first.
async fn child_failing_provider() -> (String, tokio::task::JoinHandle<()>) {
    async fn answer(body: String) -> Response {
        let request: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let messages = request["messages"].as_array().cloned().unwrap_or_default();
        let last = messages.last().cloned().unwrap_or_default();
        let role = last["role"].as_str().unwrap_or_default();
        let text = match &last["content"] {
            serde_json::Value::String(text) => text.clone(),
            content => content.to_string(),
        };
        if role == "user" && text.contains("Find X") {
            // The child's request fails, which its parent later reads.
            return Response::builder()
                .status(400)
                .body(axum::body::Body::from(
                    "the fake Provider refused the child",
                ))
                .unwrap();
        }
        let reply = if role == "user" && text.contains("Research X") {
            // The parent's first request asks for the Subagent.
            tool_body(
                0,
                &[(
                    "subagent_spawn".to_owned(),
                    serde_json::json!({"title": "Research", "prompt": "Find X"}),
                )],
            )
        } else {
            text_body("the parent acknowledged")
        };
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(reply))
            .unwrap()
    }

    let app = Router::new().route("/v1/chat/completions", post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}/v1"), task)
}

/// One signed-in User, their Primary Bot, and the Chat the CLI reads.
struct SubagentBot {
    /// The Space; dropping it stops the Bot's runs.
    _server: SpaceProcess,
    /// The Space home the CLI commands use.
    home: PathBuf,
    /// The signed-in User's saved credential.
    credential: PathBuf,
    /// The Bot identifier.
    bot: String,
    /// The User's Chat with the Bot.
    chat: String,
    /// The fake Provider; aborted before the Space stops.
    provider: tokio::task::JoinHandle<()>,
    /// Holds the fixture's scratch directory until its processes are gone.
    _directory: tempfile::TempDir,
}

impl Drop for SubagentBot {
    fn drop(&mut self) {
        self.provider.abort();
    }
}

async fn subagent_bot() -> SubagentBot {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (base, provider) = child_failing_provider().await;
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");
    // The Space offers its own welcome Bot first, so make Scout the Primary.
    let bot = first_word(&field(&created, "Created Bot "));
    run(&home, &credential, &["bot", "primary", "set", &bot]);

    SubagentBot {
        _server: server,
        home,
        credential,
        bot,
        chat,
        provider,
        _directory: directory,
    }
}

/// Waits for the one Subagent to fail and returns its identifier.
async fn wait_for_failed_subagent(bot: &SubagentBot) -> String {
    let mut last = String::new();
    let waiting = async {
        loop {
            last = run(&bot.home, &bot.credential, &["subagent", "list", "--json"]);
            let answer: serde_json::Value = serde_json::from_str(&last).unwrap();
            if let Some(item) = answer["subagents"]
                .as_array()
                .and_then(|items| items.first())
                && item["status"] == "failed"
            {
                return item["subagent"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), waiting)
        .await
        .unwrap_or_else(|_| panic!("the Subagent never failed:\n{last}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_list_and_show_read_one_conversation() {
    let bot = subagent_bot().await;
    // A Group with no Subagents proves `--group` scopes another Conversation.
    let group = first_word(&field(
        &run(
            &bot.home,
            &bot.credential,
            &["group", "create", "Research Team"],
        ),
        "Created Group ",
    ));

    let sent = run(
        &bot.home,
        &bot.credential,
        &[
            "chat",
            "send",
            "--chat",
            &bot.chat,
            "Research X in the background.",
        ],
    );
    assert!(sent.contains("the parent acknowledged"), "{sent}");

    let subagent = wait_for_failed_subagent(&bot).await;

    // The default is the Primary Bot's Chat, and one row per Subagent.
    let listed = run(&bot.home, &bot.credential, &["subagent", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains(subagent.as_str()))
        .unwrap_or_else(|| panic!("the Subagent is not listed:\n{listed}"));
    assert!(line.contains("  failed  "), "{line}");
    assert!(line.contains("  1 run  Research"), "{line}");

    // `--bot` reads the name and opens the same Chat; `--chat` names it.
    let by_bot = run(
        &bot.home,
        &bot.credential,
        &["subagent", "list", "--bot", "Scout"],
    );
    assert_eq!(by_bot, listed);
    let by_bot_id = run(
        &bot.home,
        &bot.credential,
        &["subagent", "list", "--bot", &bot.bot],
    );
    assert_eq!(by_bot_id, listed);
    let by_chat = run(
        &bot.home,
        &bot.credential,
        &["subagent", "list", "--chat", &bot.chat],
    );
    assert_eq!(by_chat, listed);

    // A Group by name resolves to its own Conversation, which has none.
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["subagent", "list", "--group", "Research Team"],
        )
        .trim(),
        "No Subagents."
    );
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["subagent", "list", "--group", &group],
        )
        .trim(),
        "No Subagents.",
        "a Group identifier reads the same Group"
    );

    // `--json` keeps the Space's list answer for a script.
    let answer: serde_json::Value = serde_json::from_str(&run(
        &bot.home,
        &bot.credential,
        &["subagent", "list", "--json"],
    ))
    .unwrap();
    assert_eq!(answer["subagents"][0]["subagent"], subagent.as_str());
    assert_eq!(answer["subagents"][0]["title"], "Research");
    assert_eq!(answer["subagents"][0]["status"], "failed");
    assert_eq!(answer["subagents"][0]["runs"], 1);

    // `show` names the failing Run, when it started, and its cause.
    let shown = run(&bot.home, &bot.credential, &["subagent", "show", &subagent]);
    assert!(
        shown.starts_with(&format!("Subagent {subagent}: failed\n")),
        "{shown}"
    );
    assert!(shown.contains("  started_at "), "{shown}");
    assert!(shown.contains("  plan 0 entries\n"), "{shown}");
    assert!(shown.contains("  steps 0\n"), "{shown}");
    assert!(
        shown
            .lines()
            .any(|line| line.trim_start().starts_with("error ") && line.contains("refused")),
        "{shown}"
    );
    // The answer hands the run id to `run show` so the steps are readable.
    let run_id = first_word(&field(&shown, "run "));
    assert!(
        run(&bot.home, &bot.credential, &["run", "show", &run_id]).contains("failed"),
        "`run show` reads the Subagent's Run"
    );

    // The detail answer stays the same JSON fields under `--json`.
    let detail: serde_json::Value = serde_json::from_str(&run(
        &bot.home,
        &bot.credential,
        &["subagent", "show", &subagent, "--json"],
    ))
    .unwrap();
    assert_eq!(detail["subagent"], subagent.as_str());
    assert_eq!(detail["run"], run_id.as_str());
    assert_eq!(detail["status"], "failed");
    assert!(detail["started_at"].is_string(), "{detail}");
    assert!(
        detail["error"]
            .as_str()
            .is_some_and(|e| e.contains("refused")),
        "{detail}"
    );
    assert_eq!(detail["plan"], 0);
    assert_eq!(detail["steps"], 0);

    // A Conversation target is one of the three, never several.
    let refused = cli(
        &bot.home,
        &bot.credential,
        &["subagent", "list", "--chat", &bot.chat, "--bot", "Scout"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}
