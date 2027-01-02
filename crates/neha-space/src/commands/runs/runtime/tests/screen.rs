use super::*;

/// Saves a Vault entry the Bot's current selection never carries, but the
/// Computer was exposed to before, so the history scrubber must include it.
async fn save_mcp_history_credential(
    space: &TestSpace,
    owner: Id,
    bot: Id,
    computer: Id,
    name: &str,
    value: Option<&str>,
) -> Id {
    let entry = Id::new();
    let sealed = Id::new();
    let saved = VaultSaved {
        entry,
        owner,
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: name.to_owned(),
        hint: "Previously exposed.".to_owned(),
        bots: VaultBots::Chosen(Vec::new()),
        request: None,
        replaced: None,
        sealed: Some(sealed),
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
    };
    let mut writes = Vec::new();
    if let Some(value) = value {
        let ciphertext = space
            .plane
            .secrets
            .seal_vault_value(entry, owner, sealed, value)
            .unwrap();
        writes.push(neha_record_sql::store::VaultValueWrite::Upsert {
            entry,
            owner,
            sealed,
            ciphertext,
        });
    }
    space
        .record_with_vault(
            Id::new(),
            "vault-history",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    serde_json::to_value(saved).unwrap(),
                )
                .at_version(1)
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot),
                    json!({"entry": entry, "bot": bot, "computer": computer}),
                )
                .acting(owner),
            ],
            json!({}),
            writes,
        )
        .await;
    entry
}

/// Saves one templated Vault entry with one secret value.
async fn save_template_credential(
    space: &TestSpace,
    owner: Id,
    name: &str,
    field: &str,
    value: &str,
    template: neha::vault::VaultTemplate,
) -> Id {
    let schema = match template {
        neha::vault::VaultTemplate::Login => VaultSchema::login(),
        neha::vault::VaultTemplate::Card => VaultSchema::card(),
        other => panic!("unexpected test template {other:?}"),
    };
    let plaintext = encode_secret_values(
        Some(&schema),
        &BTreeMap::from([(field.to_owned(), value.to_owned())]),
    )
    .expect("the schema encodes the secret values");
    let entry = Id::new();
    let sealed = Id::new();
    let saved = VaultSaved {
        entry,
        owner,
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: name.to_owned(),
        hint: String::new(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(sealed),
        template: Some(template),
        schema: None,
        values: None,
        ephemeral_run: None,
    };
    save_entry(space, owner, entry, sealed, &plaintext, saved, 2).await;
    entry
}

fn mcp_test_tool(computer: Id, tool: &str) -> neha_bot::run::ExposedMcpTool {
    neha_bot::run::ExposedMcpTool {
        model_name: String::new(),
        server: neha::computer::computer_mcp_server_id(computer, "fake"),
        server_name: "computer:fake".to_owned(),
        tool: tool.to_owned(),
        description: "Test tool.".to_owned(),
        input_schema: json!({"type": "object"}),
        ui_resource: None,
        read_only_hint: Some(true),
        destructive_hint: false,
        computer: Some(neha_bot::run::ComputerMcpSource {
            computer,
            server: "fake".to_owned(),
        }),
    }
}

#[tokio::test]
async fn computer_mcp_answers_and_errors_scrub_current_and_historical_vault_values() {
    use crate::computer_link::{AccessCapabilities, Answer, McpResultBlock, ScreenDeclaration};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    space.plane.state.write().unwrap().attended_runs.insert(run);
    save_environment_credential(&space, owner, "current", "current-secret-111").await;
    save_mcp_history_credential(
        &space,
        owner,
        bot,
        computer,
        "history",
        Some("history-secret-222"),
    )
    .await;
    let (frames, mut incoming) = tokio::sync::mpsc::channel(8);
    let link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let responder = {
        let link = Arc::clone(&link);
        tokio::spawn(async move {
            while let Some(frame) = incoming.recv().await {
                let neha_computer::channel::HostFrame::McpCall { id, tool, .. } = frame else {
                    continue;
                };
                let answer = if tool == "fail" {
                    Answer::Failed("server error: current-secret-111 history-secret-222".to_owned())
                } else {
                    Answer::McpResult {
                        content: vec![McpResultBlock::Text(
                            "ok current-secret-111 history-secret-222".to_owned(),
                        )],
                        is_error: false,
                    }
                };
                link.deliver(id, answer);
            }
        })
    };
    let groups = GroupLocks::default();
    let (inner, _outgoing, _remote) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let failed = runtime
        .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "fail"), &json!({}))
        .await;
    assert_eq!(failed.status, neha_computer::ActionStatus::Failed);
    assert!(
        !failed.output.text.contains("current-secret-111")
            && !failed.output.text.contains("history-secret-222"),
        "the MCP error is scrubbed: {:?}",
        failed.output.text
    );
    assert!(
        failed.output.text.contains("[redacted]"),
        "{:?}",
        failed.output.text
    );
    let ok = runtime
        .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
        .await;
    assert_eq!(ok.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        !ok.output.text.contains("current-secret-111")
            && !ok.output.text.contains("history-secret-222"),
        "the MCP answer is scrubbed: {:?}",
        ok.output.text
    );
    assert!(
        ok.output.text.contains("[redacted]"),
        "{:?}",
        ok.output.text
    );
    // The dispatch path rechecks attendance too: an owner who left after
    // approval cannot have a Computer MCP call run unattended.
    space
        .plane
        .state
        .write()
        .unwrap()
        .attended_runs
        .remove(&run);
    let unattended = runtime
        .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
        .await;
    assert_eq!(unattended.status, neha_computer::ActionStatus::Failed);
    assert!(
        unattended.output.text.contains("watching"),
        "the dispatch refusal names attendance: {:?}",
        unattended.output.text
    );
    responder.abort();
}

#[tokio::test]
async fn computer_mcp_withholds_text_when_vault_history_is_unreadable() {
    use crate::computer_link::{AccessCapabilities, ScreenDeclaration};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    space.plane.state.write().unwrap().attended_runs.insert(run);
    // A Vault history entry this Computer used before has no readable
    // value, so the Space cannot name every secret the machine may hold.
    save_mcp_history_credential(&space, owner, bot, computer, "unreadable", None).await;
    let (frames, mut incoming) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let groups = GroupLocks::default();
    let (inner, _outgoing, _remote) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let result = runtime
        .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    assert!(
        !result.output.text.contains("secret"),
        "the answer is withheld, not sent: {:?}",
        result.output.text
    );
    assert!(
        incoming.try_recv().is_err(),
        "an answer that cannot be scrubbed is never requested from the Computer"
    );
}

#[test]
fn computer_mcp_results_and_failures_are_bounded_like_success_text() {
    use neha_computer::channel::{McpContentBlock, McpToolResult};

    let scrubber = neha_bot::run::redaction::Scrubbed::new(
        Some("run-token-123"),
        &["vault-secret-456".to_owned()],
    );
    let limit = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
    let huge = format!(
        "vault-secret-456 run-token-123 {}",
        "x".repeat(limit + 1024)
    );
    let failure = super::super::computer_mcp_failure(&huge, &scrubber);
    assert_eq!(failure.status, neha_computer::ActionStatus::Failed);
    assert!(failure.output.text.len() <= limit);
    assert!(failure.output.text.contains("[redacted]"));
    assert!(failure.output.text.contains("[truncated]"));
    assert!(!failure.output.text.contains("vault-secret-456"));

    let outcome = |is_error| McpToolResult {
        content: vec![McpContentBlock::Text { text: huge.clone() }],
        is_error,
    };
    let (success, picture) = super::super::computer_mcp_action_result(outcome(false), &scrubber);
    assert_eq!(success.status, neha_computer::ActionStatus::Succeeded);
    assert!(success.output.text.len() <= limit);
    assert!(success.output.text.contains("[truncated]"));
    assert!(picture.is_none());
    let (error, _) = super::super::computer_mcp_action_result(outcome(true), &scrubber);
    assert_eq!(error.status, neha_computer::ActionStatus::Failed);
    assert!(error.output.text.len() <= limit);
    assert!(error.output.text.contains("[truncated]"));
    assert!(!error.output.text.contains("vault-secret-456"));
}

#[test]
fn computer_mcp_text_crossing_the_result_limit_is_scrubbed_before_bounding() {
    use neha_computer::channel::{McpContentBlock, McpToolResult};

    let limit = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
    let secret = "vault-secret-456";
    let text = format!(
        "{}vault-secret-456{}",
        "a".repeat(limit - 8),
        "z".repeat(100)
    );
    let scrubber =
        neha_bot::run::redaction::Scrubbed::new(Some("run-token-123"), &[secret.to_owned()]);
    let (result, _) = super::super::computer_mcp_action_result(
        McpToolResult {
            content: vec![McpContentBlock::Text { text }],
            is_error: false,
        },
        &scrubber,
    );
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(result.output.text.len() <= limit);
    assert!(!result.output.text.contains(secret));
    assert!(
        !result.output.text.contains("vault-"),
        "no partial secret prefix survives the Space bound"
    );
    assert!(
        result.output.text.contains("[truncated]"),
        "the Space bounds only after scrubbing"
    );
}

/// Builds one recorded action view for screen-history tests.
fn screen_action_view(
    tool: &str,
    arguments: Value,
    status: neha::record::ActionStatus,
    output: &str,
    image: Option<&str>,
) -> ActionView {
    ActionView {
        id: Id::new(),
        step: 1,
        tool: tool.to_owned(),
        arguments,
        server: None,
        computer: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status,
        output: output.to_owned(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: image.map(str::to_owned),
        refused_reason: None,
        refused_computer: None,
    }
}

/// Answers one screenshot frame with a real JPEG picture.
fn picture_answer(picture: &neha_computer::Picture, text: &str) -> Answer {
    Answer::ActionResult {
        result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(text)),
        picture: Some(crate::computer_link::PictureBytes {
            media_type: picture.media_type.to_owned(),
            bytes: picture.bytes.to_vec(),
            width: picture.width,
            height: picture.height,
            display_width: picture.display_width,
            display_height: picture.display_height,
        }),
        ui_preview: None,
    }
}

#[test]
fn screen_picture_history_ignores_files_and_resets_on_a_new_picture() {
    use super::super::{
        UNCHANGED_SCREEN_TEXT, last_screen_digest_in, unchanged_screen_act_streak_in,
    };

    let home = Id::new();
    let mut run = run_view(None);
    run.computer = Some(home);
    let digest_a = neha::blob::digest(b"picture-a");
    let digest_b = neha::blob::digest(b"picture-b");
    run.actions.push(screen_action_view(
        "read_file",
        json!({"path": "diagram.jpg"}),
        neha::record::ActionStatus::Succeeded,
        "image",
        Some(&digest_a),
    ));
    assert_eq!(
        last_screen_digest_in(&run, home, home),
        None,
        "an image file is not a screen picture"
    );
    run.actions.push(screen_action_view(
        "screenshot",
        json!({}),
        neha::record::ActionStatus::Succeeded,
        "screenshot 2x2",
        Some(&digest_a),
    ));
    assert_eq!(
        last_screen_digest_in(&run, home, home).as_deref(),
        Some(digest_a.as_str())
    );
    let unchanged = format!("1 action completed\nscreenshot: {UNCHANGED_SCREEN_TEXT}");
    run.actions.push(screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": true}),
        neha::record::ActionStatus::Succeeded,
        &unchanged,
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
    // Other actions neither add nor reset the blind screen_act count:
    // a text-only deduplicated screenshot is still the same picture, and a
    // semantic snapshot or shell action does not change the screen state
    // recorded here.
    run.actions.push(screen_action_view(
        "screenshot",
        json!({}),
        neha::record::ActionStatus::Succeeded,
        UNCHANGED_SCREEN_TEXT,
        None,
    ));
    run.actions.push(screen_action_view(
        "browser_snapshot",
        json!({}),
        neha::record::ActionStatus::Succeeded,
        "URL: https://example.com\nTitle: Example",
        None,
    ));
    run.actions.push(screen_action_view(
        "shell",
        json!({"command": "true"}),
        neha::record::ActionStatus::Succeeded,
        "",
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
    run.actions.push(screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": true}),
        neha::record::ActionStatus::Succeeded,
        &unchanged,
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
    // A batch that did not ask for a trailing look does not count.
    run.actions.push(screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": false}),
        neha::record::ActionStatus::Succeeded,
        &format!("text mentions {UNCHANGED_SCREEN_TEXT}"),
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
    // A failed batch does not count either.
    run.actions.push(screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": true}),
        neha::record::ActionStatus::Failed,
        UNCHANGED_SCREEN_TEXT,
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
    // A plain screenshot whose picture is new resets the streak and
    // becomes the comparison point.
    run.actions.push(screen_action_view(
        "screenshot",
        json!({}),
        neha::record::ActionStatus::Succeeded,
        "screenshot 2x2",
        Some(&digest_b),
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 0);
    assert_eq!(
        last_screen_digest_in(&run, home, home).as_deref(),
        Some(digest_b.as_str())
    );
    run.actions.push(screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": true}),
        neha::record::ActionStatus::Succeeded,
        &unchanged,
        None,
    ));
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
    // An action on another Computer does not extend this screen's streak.
    let mut other = screen_action_view(
        "screen_act",
        json!({"actions": [], "observe": true}),
        neha::record::ActionStatus::Succeeded,
        &unchanged,
        None,
    );
    other.computer = Some(Id::new());
    run.actions.push(other);
    assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
}

#[tokio::test]
async fn an_explicit_screenshot_always_returns_its_picture_even_when_unchanged() {
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
    let digest = neha::blob::digest(&picture.bytes);
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .runs
            .get_mut(&run)
            .expect("the run")
            .actions
            .push(screen_action_view(
                "screenshot",
                json!({}),
                neha::record::ActionStatus::Succeeded,
                "screenshot 2x2",
                Some(&digest),
            ));
    }
    let groups = GroupLocks::default();
    let screenshot = || Action::Screen {
        command: neha_computer::ScreenCommand::Screenshot,
    };

    // An explicit screenshot is never deduplicated: the Model asked to see
    // the screen, so identical pixels still attach their picture.
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let first_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let (unchanged, ()) = tokio::join!(first_runtime.execute(screenshot()), async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("a frame")
        else {
            panic!("expected an action frame");
        };
        link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
    });
    assert_eq!(unchanged.status, ActionStatus::Succeeded, "{unchanged:?}");
    assert_eq!(unchanged.output.text, "screenshot 2x2 (321 bytes)");
    assert!(unchanged.error.is_none());
    assert!(
        first_runtime.take_picture().is_some(),
        "an explicit screenshot keeps its picture even unchanged"
    );

    // A second unchanged explicit screenshot also keeps its picture.
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let second_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let (still_unchanged, ()) = tokio::join!(second_runtime.execute(screenshot()), async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("a frame")
        else {
            panic!("expected an action frame");
        };
        link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
    });
    assert_eq!(still_unchanged.output.text, "screenshot 2x2 (321 bytes)");
    assert!(second_runtime.take_picture().is_some());

    // Changed pixels are attached as before.
    let changed = neha_computer::encode_picture(&[0xff; 12], 2, 2).expect("a JPEG");
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let third_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let (fresh, ()) = tokio::join!(third_runtime.execute(screenshot()), async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("a frame")
        else {
            panic!("expected an action frame");
        };
        link.deliver(id, picture_answer(&changed, "screenshot 2x2 (456 bytes)"));
    });
    assert_eq!(fresh.status, ActionStatus::Succeeded, "{fresh:?}");
    assert_eq!(fresh.output.text, "screenshot 2x2 (456 bytes)");
    assert!(
        third_runtime.take_picture().is_some(),
        "a changed screenshot keeps its picture"
    );
}

#[tokio::test]
async fn a_screen_act_tail_deduplicates_only_while_the_previous_picture_is_in_context() {
    use super::super::UNCHANGED_SCREEN_TEXT;
    use neha_computer::{ComputerRuntime as _, ScreenCommand};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
    let digest = neha::blob::digest(&picture.bytes);
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .runs
            .get_mut(&run)
            .expect("the run")
            .actions
            .push(screen_action_view(
                "screenshot",
                json!({}),
                neha::record::ActionStatus::Succeeded,
                "screenshot 2x2",
                Some(&digest),
            ));
        // Older than the newest KEPT_TOOL_RESULTS results: the projection
        // may already have pruned this picture.
        for _ in 0..neha_loop::KEPT_TOOL_RESULTS {
            state
                .runs
                .get_mut(&run)
                .expect("the run")
                .actions
                .push(screen_action_view(
                    "screen_act",
                    json!({"actions": []}),
                    neha::record::ActionStatus::Succeeded,
                    "done",
                    None,
                ));
        }
    }
    let groups = GroupLocks::default();
    let batch = neha_loop::ScreenBatch {
        commands: vec![neha_loop::ScreenStep::Command(
            ScreenCommand::CursorPosition,
        )],
        observe: true,
    };
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let call = neha_loop::run::Runtime::serve_on(
        &redacting,
        None,
        Id::new(),
        neha_loop::SpaceCall::ScreenAct(batch.clone()),
    );
    let (result, ()) = tokio::join!(call, async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("the command frame")
        else {
            panic!("expected a command frame");
        };
        link.deliver(id, answer("10,20"));
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("the screenshot frame")
        else {
            panic!("expected a screenshot frame");
        };
        link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
    });
    let result = result.expect("screen_act serves");
    assert!(
        !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
        "a picture that may have been pruned is never deduplicated: {}",
        result.output.text
    );
    assert!(
        redacting.take_picture().is_some(),
        "the pruned-context tail keeps its picture"
    );

    // A compaction after the previous picture likewise disables dedup.
    // It is appended through the real ProjectedStore: reducers write
    // Compactions into the cold projection and keep them out of Hot state,
    // so the runtime must read the durable projection rather than a Hot
    // `state.compactions` map.
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let message = Id::new();
    let message_event = space
        .record_events(
            Id::new(),
            "f2-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "go", "run": run}),
            )],
            json!({}),
        )
        .await;
    let message_seq = message_event
        .last()
        .expect("the message event was appended")
        .seq;
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .runs
            .get_mut(&run)
            .expect("the run")
            .actions
            .push(screen_action_view(
                "screenshot",
                json!({}),
                neha::record::ActionStatus::Succeeded,
                "screenshot 2x2",
                Some(&digest),
            ));
    }
    // The reply whose picture the compaction covers was recorded at an
    // earlier cursor; the compaction event follows it.
    space
        .record(
            Id::new(),
            "f2-reply",
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": null,
                        "calls": [],
                        "usage": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    space
        .record(
            Id::new(),
            "f2-compaction",
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "bot": bot,
                        "up_to_seq": message_seq,
                        "summary": "summary",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert!(
        space
            .plane
            .store
            .reader()
            .compaction(chat, None, bot)
            .await
            .unwrap()
            .is_some(),
        "the durable compaction row is the authority"
    );
    let screenshot_tail = || neha_loop::ScreenBatch {
        commands: vec![neha_loop::ScreenStep::Command(
            ScreenCommand::CursorPosition,
        )],
        observe: true,
    };
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let call = neha_loop::run::Runtime::serve_on(
        &redacting,
        None,
        Id::new(),
        neha_loop::SpaceCall::ScreenAct(screenshot_tail()),
    );
    let (result, ()) = tokio::join!(call, async {
        for expected in ["the command frame", "the screenshot frame"] {
            let neha_computer::channel::HostFrame::Action { id, .. } = outgoing
                .recv()
                .await
                .unwrap_or_else(|| panic!("missing {expected}"))
            else {
                panic!("expected {expected}");
            };
            if expected == "the command frame" {
                link.deliver(id, answer("10,20"));
            } else {
                link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
            }
        }
    });
    let result = result.expect("screen_act serves");
    assert!(
        !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
        "a picture taken before a compaction is never deduplicated: {}",
        result.output.text
    );
    assert!(redacting.take_picture().is_some());
    assert_eq!(neha_loop::KEPT_TOOL_RESULTS, 3);

    // Four recorded non-Action Role::Tool results between the pictures
    // (load_tools and friends) move the previous picture out of the
    // projection window exactly as Actions do.
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .runs
            .get_mut(&run)
            .expect("the run")
            .actions
            .push(screen_action_view(
                "screenshot",
                json!({}),
                neha::record::ActionStatus::Succeeded,
                "screenshot 2x2",
                Some(&digest),
            ));
    }
    let calls: Vec<Value> = (0..4)
        .map(|index| {
            json!({
                "call": format!("load-{index}"),
                "tool": "load_tools",
                "arguments": {"tools": ["x"]},
                "refused": null,
            })
        })
        .collect();
    space
        .record(
            Id::new(),
            "f2-load-calls",
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 2,
                        "content": null,
                        "calls": calls,
                        "usage": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let call = neha_loop::run::Runtime::serve_on(
        &redacting,
        None,
        Id::new(),
        neha_loop::SpaceCall::ScreenAct(screenshot_tail()),
    );
    let (result, ()) = tokio::join!(call, async {
        for expected in ["the command frame", "the screenshot frame"] {
            let neha_computer::channel::HostFrame::Action { id, .. } = outgoing
                .recv()
                .await
                .unwrap_or_else(|| panic!("missing {expected}"))
            else {
                panic!("expected {expected}");
            };
            if expected == "the command frame" {
                link.deliver(id, answer("10,20"));
            } else {
                link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
            }
        }
    });
    let result = result.expect("screen_act serves");
    assert!(
        !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
        "non-Action tool results also move the picture out of the window: {}",
        result.output.text
    );
    assert!(redacting.take_picture().is_some());
}

#[tokio::test]
async fn three_unchanged_screen_act_tails_warn_about_the_loop() {
    use neha_computer::ComputerRuntime as _;

    use super::super::{UNCHANGED_SCREEN_LOOP, UNCHANGED_SCREEN_TEXT};

    assert_eq!(UNCHANGED_SCREEN_LOOP, 3);
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
    let digest = neha::blob::digest(&picture.bytes);
    let unchanged = format!("1 action completed\nscreenshot: {UNCHANGED_SCREEN_TEXT}");
    {
        let mut state = space.plane.state.write().unwrap();
        let actions = &mut state.runs.get_mut(&run).expect("the run").actions;
        actions.push(screen_action_view(
            "screenshot",
            json!({}),
            neha::record::ActionStatus::Succeeded,
            "screenshot 2x2",
            Some(&digest),
        ));
        for _ in 0..(UNCHANGED_SCREEN_LOOP - 1) {
            actions.push(screen_action_view(
                "screen_act",
                json!({"actions": [], "observe": true}),
                neha::record::ActionStatus::Succeeded,
                &unchanged,
                None,
            ));
        }
    }
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let groups = GroupLocks::default();
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let batch = neha_loop::ScreenBatch {
        commands: vec![neha_loop::ScreenStep::Command(
            neha_computer::ScreenCommand::CursorPosition,
        )],
        observe: true,
    };
    let call = neha_loop::run::Runtime::serve_on(
        &runtime,
        None,
        Id::new(),
        neha_loop::SpaceCall::ScreenAct(batch),
    );
    let (result, ()) = tokio::join!(call, async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("the command frame")
        else {
            panic!("expected a command frame");
        };
        link.deliver(id, answer("10,20"));
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("the screenshot frame")
        else {
            panic!("expected a screenshot frame");
        };
        link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
    });
    let result = result.expect("screen_act serves");
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    assert!(
        result
            .output
            .text
            .contains("Screen unchanged 3 times in a row"),
        "{}",
        result.output.text
    );
    assert!(
        result.output.text.contains("browser_snapshot"),
        "{}",
        result.output.text
    );
    assert!(
        runtime.take_picture().is_none(),
        "a repeated third tail attaches no duplicate picture"
    );
}

#[tokio::test]
async fn browser_tools_reach_the_current_channel() {
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    // A current daemon receives the browser command and the horizontal
    // pointer scroll axis.
    let (inner, mut outgoing, link) = remote_runtime(
        Id::new(),
        Id::new(),
        neha_computer::channel::CHANNEL_VERSION,
    );
    let navigate = Action::Screen {
        command: neha_computer::ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned(),
        },
    };
    let (ran, ()) = tokio::join!(inner.execute(navigate), async {
        let neha_computer::channel::HostFrame::Action { id, action, .. } =
            outgoing.recv().await.expect("a frame")
        else {
            panic!("expected an action frame");
        };
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: neha_computer::ScreenCommand::BrowserNavigate { .. }
            }
        ));
        link.deliver(id, answer("navigated"));
    });
    assert_eq!(ran.status, ActionStatus::Succeeded, "{ran:?}");

    let horizontal = Action::Screen {
        command: neha_computer::ScreenCommand::Pointer {
            pointer: neha_computer::Pointer::Scroll {
                x: 1,
                y: 2,
                delta: 0,
                dx: 3,
            },
        },
    };
    let (scrolled, ()) = tokio::join!(inner.execute(horizontal), async {
        let neha_computer::channel::HostFrame::Action { id, action, .. } =
            outgoing.recv().await.expect("a frame")
        else {
            panic!("expected an action frame");
        };
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: neha_computer::ScreenCommand::Pointer {
                    pointer: neha_computer::Pointer::Scroll { dx: 3, .. }
                }
            }
        ));
        link.deliver(id, answer("scrolled"));
    });
    assert_eq!(scrolled.status, ActionStatus::Succeeded, "{scrolled:?}");
}

#[tokio::test]
async fn browser_act_requires_a_look_and_fills_vault_secrets_without_echoing_them() {
    use neha_computer::ActionStatus;
    use neha_loop::{BrowserBatch, BrowserStep, SpaceCall};

    // A run that owes a fresh observation refuses browser_act before the
    // Vault is resolved or a frame leaves, so a secret fill records no use.
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    save_environment_credential(&space, owner, "site-login", "blocked-secret-value").await;
    space.plane.state.write().unwrap().require_observation(run);
    let (inner, mut outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let groups = GroupLocks::default();
    let blocked_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let blocked = neha_loop::run::Runtime::serve_on(
        &blocked_runtime,
        None,
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e2".to_owned(),
                entry: "site-login".to_owned(),
                field: None,
            }],
        }),
    )
    .await
    .expect("the runtime answers");
    assert_eq!(blocked.status, ActionStatus::Failed, "{blocked:?}");
    assert!(
        blocked.output.text.contains("browser_snapshot"),
        "{}",
        blocked.output.text
    );
    assert!(!blocked.output.text.contains("blocked-secret-value"));
    assert!(outgoing.try_recv().is_err());
    assert!(
        vault_uses(&space).await.is_empty(),
        "a refused fill never records a Vault use"
    );

    // A resolved Vault secret reaches the Computer frame and the record
    // keeps only the entry use; the tool result never contains the value.
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let entry = save_environment_credential(&space, owner, "site-login", "s3cr3t-value").await;
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let fill_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let filled = neha_loop::run::Runtime::serve_on(
        &fill_runtime,
        None,
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e2".to_owned(),
                entry: "site-login".to_owned(),
                field: None,
            }],
        }),
    );
    let (result, ()) = tokio::join!(filled, async {
        let neha_computer::channel::HostFrame::Action { id, action, .. } =
            outgoing.recv().await.expect("the fill frame")
        else {
            panic!("expected an action frame");
        };
        match action {
            neha_computer::channel::WireAction::Screen {
                command:
                    neha_computer::ScreenCommand::BrowserAct {
                        action:
                            neha::computer::BrowserAction::FillSecret {
                                target,
                                text,
                                allow_http,
                                expected_origin,
                            },
                    },
            } => {
                assert_eq!(target, "@e2");
                assert_eq!(text.as_str(), "s3cr3t-value");
                assert!(!allow_http);
                assert_eq!(expected_origin, None);
            }
            other => panic!("unexpected action frame: {other:?}"),
        }
        link.deliver(id, answer("done"));
    });
    let result = result.expect("browser_act serves");
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        !result.output.text.contains("s3cr3t-value"),
        "the tool result never echoes the secret: {}",
        result.output.text
    );
    assert_eq!(result.output.text, "1 action completed");
    let uses = format!("{:?}", vault_uses(&space).await);
    assert!(
        uses.contains(&entry.to_string()),
        "the Vault entry use is recorded: {uses}"
    );

    // A buggy daemon that echoes the value back is still scrubbed through
    // the clearing secret owner, never through an ordinary String copy.
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    save_environment_credential(&space, owner, "site-login", "echoed-secret-value").await;
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let echo_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let echoed = neha_loop::run::Runtime::serve_on(
        &echo_runtime,
        None,
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e2".to_owned(),
                entry: "site-login".to_owned(),
                field: None,
            }],
        }),
    );
    let (result, ()) = tokio::join!(echoed, async {
        let neha_computer::channel::HostFrame::Action { id, .. } =
            outgoing.recv().await.expect("the fill frame")
        else {
            panic!("expected an action frame");
        };
        link.deliver(id, answer("leaked echoed-secret-value"));
    });
    let result = result.expect("browser_act serves");
    assert!(
        !result.output.text.contains("echoed-secret-value"),
        "the echoed value is scrubbed: {}",
        result.output.text
    );
    assert!(
        result.output.text.contains("[redacted]"),
        "the extra zeroizing owner feeds the scrubber: {}",
        result.output.text
    );
}

#[tokio::test]
async fn approved_http_browser_fill_pins_origin_and_never_grants_cards_http() {
    use neha_computer::ActionStatus;
    use neha_loop::{BrowserBatch, BrowserStep, SpaceCall};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    save_template_credential(
        &space,
        owner,
        "site-login",
        "password",
        "s3cr3t-value",
        neha::vault::VaultTemplate::Login,
    )
    .await;
    save_template_credential(
        &space,
        owner,
        "travel-card",
        "card_number",
        "4242424242424242",
        neha::vault::VaultTemplate::Card,
    )
    .await;
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let groups = GroupLocks::default();
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);

    // An answered non-card approval carries the pinned HTTP origin and the
    // daemon receives `allow_http = true` with that exact `expected_origin`.
    let filled = neha_loop::run::Runtime::serve_on_approved(
        &runtime,
        None,
        Some("http://127.0.0.1:8080"),
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e2".to_owned(),
                entry: "site-login".to_owned(),
                field: Some("password".to_owned()),
            }],
        }),
    );
    let (result, ()) = tokio::join!(filled, async {
        let neha_computer::channel::HostFrame::Action { id, action, .. } =
            outgoing.recv().await.expect("the fill frame")
        else {
            panic!("expected an action frame");
        };
        match action {
            neha_computer::channel::WireAction::Screen {
                command:
                    neha_computer::ScreenCommand::BrowserAct {
                        action:
                            neha::computer::BrowserAction::FillSecret {
                                target,
                                text,
                                allow_http,
                                expected_origin,
                            },
                    },
            } => {
                assert_eq!(target, "@e2");
                assert_eq!(text.as_str(), "s3cr3t-value");
                assert!(allow_http);
                assert_eq!(expected_origin.as_deref(), Some("http://127.0.0.1:8080"));
            }
            other => panic!("unexpected action frame: {other:?}"),
        }
        link.deliver(id, answer("done"));
    });
    let result = result.expect("browser_act serves");
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!result.output.text.contains("s3cr3t-value"));

    // Defense in depth: a payment card never receives an HTTP allowance even
    // when an approved HTTP origin reached the runtime.
    let filled = neha_loop::run::Runtime::serve_on_approved(
        &runtime,
        None,
        Some("http://127.0.0.1:8080"),
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e2".to_owned(),
                entry: "travel-card".to_owned(),
                field: Some("card_number".to_owned()),
            }],
        }),
    );
    let (result, ()) = tokio::join!(filled, async {
        let neha_computer::channel::HostFrame::Action { id, action, .. } =
            outgoing.recv().await.expect("the card frame")
        else {
            panic!("expected an action frame");
        };
        match action {
            neha_computer::channel::WireAction::Screen {
                command:
                    neha_computer::ScreenCommand::BrowserAct {
                        action:
                            neha::computer::BrowserAction::FillSecret {
                                text,
                                allow_http,
                                expected_origin,
                                ..
                            },
                    },
            } => {
                assert_eq!(text.as_str(), "4242424242424242");
                assert!(!allow_http);
                assert_eq!(expected_origin, None);
            }
            other => panic!("unexpected action frame: {other:?}"),
        }
        link.deliver(id, answer("done"));
    });
    let result = result.expect("browser_act serves");
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!result.output.text.contains("4242424242424242"));
}

#[tokio::test]
async fn hosted_screen_lease_is_mutually_exclusive_per_bot_and_releases_on_end() {
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _, ScreenCommand};

    let (space, owner, computer, bot, chat, run_a) = protocol_space().await;
    // Switch the fixture Computer to Hosted so each Bot owns an exclusive
    // screen keyed by `(computer, bot)`.
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&computer)
        .unwrap()
        .kind = "hosted".to_owned();

    // Add a Group ("Design Review") for a second concurrent Run of the same
    // Bot, plus a second Bot on the same Hosted Computer.
    let group = Id::new();
    let run_b = Id::new();
    let other_bot = Id::new();
    let other_chat = Id::new();
    let other_run = Id::new();
    space
        .record(
            Id::new(),
            "hosted-screen-lease-setup",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Design Review",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot},
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": other_bot,
                        "owner": owner,
                        "name": "Cipher",
                        "computer": computer,
                        "chat": other_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run_b,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run_b,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(other_bot),
                    json!({
                        "run": other_run,
                        "chat": other_chat,
                        "bot": other_bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(other_bot),
                    json!({
                        "run": other_run,
                        "chat": other_chat,
                        "bot": other_bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let groups = GroupLocks::default();
    let (inner_a, mut outgoing_a, link_a) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let (inner_b, mut outgoing_b, link_b) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let (inner_other, mut outgoing_other, link_other) =
        remote_runtime(computer, other_bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime_a = runtime(
        &space,
        (owner, computer, bot, chat, run_a),
        inner_a,
        &groups,
    );
    let runtime_b = runtime(
        &space,
        (owner, computer, bot, group, run_b),
        inner_b,
        &groups,
    );
    let runtime_other = runtime(
        &space,
        (owner, computer, other_bot, other_chat, other_run),
        inner_other,
        &groups,
    );

    // Run B acquires the Hosted screen lease in Group "Design Review".
    let (first, ()) = tokio::join!(
        runtime_b.execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing_b.recv().await.expect("Run B reaches the screen")
            else {
                panic!("expected an action frame");
            };
            link_b.deliver(id, answer("shot-b"));
        }
    );
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");

    // Re-acquiring by the same Run B is idempotent.
    let (repeat, ()) = tokio::join!(
        runtime_b.execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action { id, .. } = outgoing_b
                .recv()
                .await
                .expect("Run B repeats on its own lease")
            else {
                panic!("expected an action frame");
            };
            link_b.deliver(id, answer("shot-b-2"));
        }
    );
    assert_eq!(repeat.status, ActionStatus::Succeeded, "{repeat:?}");

    // Run A (same Bot, same Hosted Computer, different Conversation) is
    // refused immediately without blocking or sending any frame.
    let busy = runtime_a
        .execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        })
        .await;
    assert_eq!(busy.status, ActionStatus::Failed, "{busy:?}");
    assert!(
        busy.output.text.contains(&run_b.to_string())
            && busy.output.text.contains("Design Review")
            && busy.output.text.contains(&group.to_string()),
        "busy refusal names the holding Run and Group: {}",
        busy.output.text
    );
    assert!(
        outgoing_a.try_recv().is_err(),
        "a refused screen action never sends a frame to the Computer"
    );

    // Another Bot on the same Hosted Computer has its own exclusive screen
    // lease and is not blocked by Run B.
    let (other_ok, ()) = tokio::join!(
        runtime_other.execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action { id, .. } = outgoing_other
                .recv()
                .await
                .expect("other Bot has its own Hosted screen")
            else {
                panic!("expected an action frame");
            };
            link_other.deliver(id, answer("shot-other"));
        }
    );
    assert_eq!(other_ok.status, ActionStatus::Succeeded, "{other_ok:?}");

    // Once Run B finishes, Run A acquires the Hosted screen lease immediately.
    let ended = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        json!({"run": run_b, "status": "succeeded"}),
    )
    .acting(owner);
    space
        .record(Id::new(), "hosted-run-b-finished", vec![ended], json!({}))
        .await;
    let (after_end, ()) = tokio::join!(
        runtime_a.execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action { id, .. } = outgoing_a
                .recv()
                .await
                .expect("Run A acquires the screen after Run B ends")
            else {
                panic!("expected an action frame");
            };
            link_a.deliver(id, answer("shot-a"));
        }
    );
    assert_eq!(after_end.status, ActionStatus::Succeeded, "{after_end:?}");
}

#[tokio::test]
async fn local_screen_lease_blocks_a_second_bot_on_the_same_computer_without_vault_audit() {
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _, ScreenCommand};
    use neha_loop::{
        SpaceCall,
        tools::{BrowserBatch, BrowserStep},
    };

    let (space, owner, computer, bot_a, chat_a, run_a) = protocol_space().await;
    save_environment_credential(&space, owner, "site-login", "local-secret-value").await;

    let bot_b = Id::new();
    let chat_b = Id::new();
    let run_b = Id::new();
    space
        .record(
            Id::new(),
            "local-screen-lease-second-bot",
            vec![
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot_b,
                        "owner": owner,
                        "name": "Cipher",
                        "computer": computer,
                        "chat": chat_b,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat_b, "owner": owner, "bot": bot_b}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot_b),
                    json!({
                        "run": run_b,
                        "chat": chat_b,
                        "bot": bot_b,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot_b),
                    json!({
                        "run": run_b,
                        "chat": chat_b,
                        "bot": bot_b,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let groups = GroupLocks::default();
    let (inner_a, mut outgoing_a, link_a) =
        remote_runtime(computer, bot_a, neha_computer::channel::CHANNEL_VERSION);
    let (inner_b, mut outgoing_b, _link_b) =
        remote_runtime(computer, bot_b, neha_computer::channel::CHANNEL_VERSION);
    let runtime_a = runtime(
        &space,
        (owner, computer, bot_a, chat_a, run_a),
        inner_a,
        &groups,
    );
    let runtime_b = runtime(
        &space,
        (owner, computer, bot_b, chat_b, run_b),
        inner_b,
        &groups,
    );

    // Bot A acquires the shared Local Computer screen lease.
    let (first, ()) = tokio::join!(
        runtime_a.execute(Action::Screen {
            command: ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing_a.recv().await.expect("Bot A reaches the screen")
            else {
                panic!("expected an action frame");
            };
            link_a.deliver(id, answer("shot-local-a"));
        }
    );
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");

    // Bot B on the SAME Local Computer is refused immediately on a secret
    // browser fill, with no frame sent and no Vault use recorded.
    let refused = neha_loop::run::Runtime::serve_on(
        &runtime_b,
        None,
        Id::new(),
        SpaceCall::BrowserAct(BrowserBatch {
            actions: vec![BrowserStep::FillSecret {
                target: "@e1".to_owned(),
                entry: "site-login".to_owned(),
                field: None,
            }],
        }),
    )
    .await
    .expect("browser_act answers");
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused.output.text.contains(&run_a.to_string())
            && refused.output.text.contains(&chat_a.to_string()),
        "busy refusal names Bot A's Run and Chat: {}",
        refused.output.text
    );
    assert!(outgoing_b.try_recv().is_err());
    assert!(
        vault_uses(&space).await.is_empty(),
        "a lease-refused secret screen action records no Vault use"
    );
}
