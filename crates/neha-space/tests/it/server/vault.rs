//! Vault credentials, generations, replay, and action scrubbing.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_asks_for_a_credential_and_the_run_resumes_with_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let value = "sk-live-credential-value-12345";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        tool("list_credentials", json!({})),
        text("I have the key."),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "deploy the release", None).await);

    // Sequence 1: the call records a request and the run waits. No step, action,
    // or final event is written, and the card carries no value.
    let shown = wait_status(&mut socket, run, "waiting").await;
    let acting = id_of(&shown["acting"]);
    let request = id_of(&shown["vault_request"]);
    assert!(
        shown["approval"].is_null(),
        "a credential request asks no approval"
    );
    let early = live_record(&running).await;
    assert_eq!(
        events_of_run(&early, EventKind::VaultRequested, run).len(),
        1
    );
    assert!(events_of_run(&early, EventKind::RunStep, run).is_empty());
    assert!(events_of_run(&early, EventKind::ActionStarted, run).is_empty());
    assert!(events_of_run(&early, EventKind::RunFinished, run).is_empty());
    let requested = events_of_run(&early, EventKind::VaultRequested, run)[0];
    assert_eq!(
        requested.data,
        json!({
            "request": request,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "step": 1,
            "index": 0,
            "call": "call-0",
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "purpose": "Push the release",
            "replace": null,
            "expires_at": null,
        })
    );
    assert!(matches!(requested.author, Author::Bot(id) if id == bot));
    assert_eq!(requested.acting, Some(acting));
    let card = pending_credential(&mut socket).await;
    assert_eq!(card["request"], json!(request));
    assert_eq!(card["run"], json!(run));
    assert_eq!(card["chat"], json!(chat));
    assert_eq!(card["bot"], json!(bot));
    assert_eq!(card["kind"], "secret");
    assert_eq!(card["name"], "site-api-key");
    assert_eq!(card["label"], "Deploy key");
    assert_eq!(card["purpose"], "Push the release");
    assert!(card["replace"].is_null());
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(listed["entries"].as_array().unwrap().is_empty());
    assert_no_plaintext("a Vault listing", value, std::slice::from_ref(&listed));

    // Sequence 2: the User saves the value; the save resumes the run. The
    // replayed call reads the recorded answer, the step completes, the next step
    // lists the entry, and the run finishes.
    let submitted = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: value.to_owned().into(),
        },
    )
    .await;
    assert_eq!(submitted["request"], json!(request));
    assert_eq!(
        submitted["entry"],
        json!(request),
        "the request's own identifier is the entry"
    );
    assert_eq!(submitted["run"], json!(run));
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(finished["vault_request"].is_null());
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "I have the key."
    );
    let messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;

    let events = live_record(&running).await;
    assert_eq!(
        events_of_run(&events, EventKind::VaultRequested, run).len(),
        1,
        "the resumed call asks no second card"
    );
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(
        answers.len(),
        2,
        "the saved request and the listing are each answered once"
    );
    let saved_answer = neha_loop::tools::request_output("site-api-key");
    let first = answers
        .iter()
        .find(|event| event.data["call"] == "call-0")
        .expect("the saved request's answer");
    assert_eq!(first.data["step"], 1);
    assert_eq!(first.data["answer"], json!(saved_answer));
    let listing = answers
        .iter()
        .find(|event| event.data["call"] == "call-1")
        .expect("the listing's answer");
    assert_eq!(listing.data["step"], 2);
    // The listing is asserted on its parsed shape, not through the production
    // formatter: one line names the entry's name, kind, label, and hint.
    let listing_answer = listing.data["answer"]
        .as_str()
        .expect("the listing's answer text");
    let lines: Vec<&str> = listing_answer.lines().collect();
    assert_eq!(lines.len(), 3, "{listing_answer}");
    assert_eq!(lines[0], "The Vault holds these entries you may use:");
    assert_eq!(
        lines[1],
        "- site-api-key (secret): Deploy key — Push the release"
    );
    assert_eq!(lines[2], "  env: SITE_API_KEY");
    assert!(
        listing_answer.contains("Deploy key — Push the release"),
        "a listing names the label and the hint: {listing_answer}"
    );

    let saved: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultSaved)
        .collect();
    assert_eq!(saved.len(), 1);
    let sealed = saved[0].data["sealed"].clone();
    assert!(
        sealed.is_string(),
        "a save names the sealed generation it activates"
    );
    assert_eq!(
        saved[0].data,
        json!({
            "entry": request,
            "owner": acting,
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Push the release",
            "bots": {"chosen": [bot]},
            "request": request,
            "replaced": null,
            "sealed": sealed,
        })
    );
    assert!(matches!(saved[0].author, Author::User(id) if id == acting));
    assert_eq!(saved[0].acting, Some(acting));
    let step_one = events_of_run(&events, EventKind::RunStep, run)
        .into_iter()
        .find(|event| event.data["step"] == 1)
        .expect("the request's step completed");
    let next_reply = events_of_run(&events, EventKind::RunReply, run)
        .into_iter()
        .find(|event| event.data["step"] == 2)
        .expect("the resumed run asked for its next step");
    assert!(saved[0].seq < first.seq, "the save precedes the answer");
    assert!(first.seq < step_one.seq, "the answer completes the step");
    assert!(
        step_one.seq < next_reply.seq,
        "the next reply follows the completed step"
    );
    assert_eq!(events_of_run(&events, EventKind::RunFinished, run).len(), 1);

    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry["entry"], json!(request));
    assert_eq!(entry["kind"], "secret");
    assert_eq!(entry["name"], "site-api-key");
    assert_eq!(entry["label"], "Deploy key");
    assert_eq!(entry["hint"], "Push the release");
    assert_eq!(entry["bots"], json!({"chosen": [bot]}));
    assert_eq!(entry["owner"], json!(acting));
    assert!(listed["requests"].as_array().unwrap().is_empty());

    // The Model read the answer and the entry's metadata, never the value. The
    // no-leak scan covers the complete serialized requests: every role, every
    // field, the tool schemas, and every tool result.
    let (tool_results, model_context) = {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 3, "one request per step the Model answered");
        let context = serde_json::to_string(&*requests).expect("the Model's requests");
        let results: Vec<String> = requests
            .iter()
            .flat_map(|request| request["messages"].as_array().cloned().unwrap_or_default())
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str().map(ToOwned::to_owned))
            .collect();
        (results, context)
    };
    assert!(
        tool_results.contains(&saved_answer),
        "the Model read the saved answer: {tool_results:?}"
    );
    assert!(
        tool_results
            .iter()
            .any(|text| text.contains("- site-api-key (secret): Deploy key — Push the release")),
        "the Model read the entry metadata: {tool_results:?}"
    );
    assert!(
        !model_context.contains(value),
        "the value never enters any field of any Model request: {model_context}"
    );
    for form in encoded_forms(value) {
        assert!(
            !model_context.contains(&form),
            "an encoded form of the value never enters the Model's context: {form}"
        );
    }

    // The vault capability streams the events, and no record event or command
    // result carries the value.
    let mut reader = open_socket_with(&running, &token, &[neha::surface::VAULT_CAPABILITY]).await;
    let (_cursor, snapshot) = snapshot_events(&mut reader).await;
    for kind in [
        EventKind::VaultRequested,
        EventKind::VaultSaved,
        EventKind::VaultAnswered,
    ] {
        assert!(
            snapshot.iter().any(|event| event.kind == kind),
            "the vault capability streams {kind:?}"
        );
    }
    let snapshot_values: Vec<Value> = snapshot
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record snapshot", value, &snapshot_values);
    let event_values: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record", value, &event_values);
    assert_no_plaintext(
        "a command result",
        value,
        &[listed, submitted, finished, messages],
    );
    assert_not_on_disk(&running.server_home(), value);

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_reaches_a_shell_and_is_scrubbed_from_its_result() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf '%s' \"$SITE_API_KEY\""})),
            tool("shell", json!({"command": "   "})),
            text("stopped"),
        ],
    )
    .await;
    let long = "sk-live/abc+def-123";
    let short = "abc12";
    let long_entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        long,
    )
    .await;
    let short_entry = save_secret(
        &mut local.socket,
        "short-key",
        "Short key",
        "A short value",
        short,
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "use the key", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    // The action frame carries the derived variables after the run's own.
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), long.to_owned())),
        "the Shell sees the entry: {env:?}"
    );
    assert!(
        env.contains(&("SHORT_KEY".to_owned(), short.to_owned())),
        "the Shell sees the short entry: {env:?}"
    );
    let first_secret = env
        .iter()
        .position(|(key, _)| !key.starts_with("NEHA_"))
        .expect("a Vault variable");
    assert_eq!(
        env.len() - first_secret,
        2,
        "the two Vault variables follow the NEHA_* ones: {env:?}"
    );
    assert!(
        env[..first_secret]
            .iter()
            .all(|(key, _)| key.starts_with("NEHA_")),
        "{env:?}"
    );

    // The fake Computer answers with every form a shell may print. The short
    // value's encoded form is a shape a shell prints for ordinary text, so only
    // its plain form is scrubbed.
    let encoded = encoded_forms(long);
    let short_standard = base64::engine::general_purpose::STANDARD.encode(short);
    let output = format!(
        "plain={long} standard={} no_pad={} url={} url_no_pad={} percent={} \
         short={short} short_standard={short_standard}",
        encoded[0], encoded[1], encoded[2], encoded[3], encoded[4]
    );
    reply_shell_action(&mut local.device, id, 0, &output).await;

    // The refused call that follows never reaches the Computer.
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "stopped"
    );

    let events = live_record(&running).await;
    let action_finished = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(
        action_finished.len(),
        2,
        "the shell ran once and the refused call recorded its failure"
    );
    let recorded_output = action_finished[0].data["output"]
        .as_str()
        .expect("the recorded output");
    assert!(recorded_output.contains("[redacted]"), "{recorded_output}");
    assert!(
        !recorded_output.contains(long),
        "the plain value is scrubbed: {recorded_output}"
    );
    for form in &encoded {
        assert!(
            !recorded_output.contains(form.as_str()),
            "the encoded form {form:?} is scrubbed: {recorded_output}"
        );
    }
    assert!(
        !recorded_output.contains(short),
        "a short value is scrubbed in plain text: {recorded_output}"
    );
    assert!(
        recorded_output.contains(&short_standard),
        "a short value's encoded form is left alone: {recorded_output}"
    );
    let shell_stdout = action_finished[0].data["shell"]["stdout"]
        .as_str()
        .expect("the structured shell stdout");
    assert!(shell_stdout.contains("[redacted]"), "{shell_stdout}");
    assert!(!shell_stdout.contains(long), "{shell_stdout}");
    assert!(!shell_stdout.contains(short), "{shell_stdout}");
    assert_eq!(
        action_finished[0].data["shell"]["stdout_sha256"],
        json!(neha_space::blobs::digest(shell_stdout.as_bytes())),
        "the fingerprint covers the redacted stdout"
    );
    assert_eq!(
        finished["actions"][0]["output"], recorded_output,
        "RunShow shows the scrubbed output"
    );
    assert_eq!(action_finished[1].data["status"], "failed");

    // The audit names every attached entry once, before the action runs; the
    // refused call records no use.
    let started = events_of_run(&events, EventKind::ActionStarted, run);
    assert_eq!(started.len(), 2);
    assert_eq!(started[0].data["action"], action_finished[0].data["action"]);
    let used: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .collect();
    assert_eq!(used.len(), 2, "one use per attached entry");
    let mut entries: Vec<Id> = used
        .iter()
        .map(|event| id_of(&event.data["entry"]))
        .collect();
    entries.sort();
    let mut expected = vec![long_entry, short_entry];
    expected.sort();
    assert_eq!(entries, expected);
    for event in &used {
        assert_eq!(event.data["bot"], json!(local.bot));
        assert_eq!(event.data["computer"], json!(local.computer));
        assert!(matches!(event.author, Author::Bot(id) if id == local.bot));
    }
    assert_eq!(
        used.iter()
            .filter(|event| event.seq > started[0].seq && event.seq < action_finished[0].seq)
            .count(),
        2,
        "each use is recorded before its action runs"
    );
    assert_eq!(
        used.iter()
            .filter(|event| event.seq > started[1].seq && event.seq < action_finished[1].seq)
            .count(),
        0,
        "a refused call records no use"
    );
    let event_values: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record", long, &event_values);
    assert_no_plaintext("the Model requests", long, &recorded.lock().unwrap());
    assert_no_plaintext("the Model requests", short, &recorded.lock().unwrap());

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_a_waiting_credential_request_and_resumes_it_after_save() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool(
                "request_credential",
                json!({
                    "label": "Deploy key",
                    "purpose": "Push the release",
                    "kind": "secret",
                    "name": "site-api-key",
                }),
            ),
            text("after restart"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "deploy", None).await);
    wait_status(&mut local.socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut local.socket).await["request"]);
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;

    // A waiting credential request survives a stop: the run is not finished and
    // the request is still pending.
    let stopped = record(root.root()).await;
    assert_eq!(
        events_of_run(&stopped, EventKind::VaultRequested, run).len(),
        1
    );
    assert!(events_of_run(&stopped, EventKind::RunFinished, run).is_empty());
    assert!(events_of_run(&stopped, EventKind::VaultAnswered, run).is_empty());

    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting"
    );
    let card = pending_credential(&mut socket).await;
    assert_eq!(card["request"], json!(request));

    // The Computer must come back before the resumed run can continue.
    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-after-restart-value".to_owned().into(),
        },
    )
    .await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, local.chat).await["text"],
        "after restart"
    );
    let events = live_record(&second).await;
    assert_eq!(
        events_of_run(&events, EventKind::VaultRequested, run).len(),
        1,
        "the resumed run asks no second card"
    );
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].data["call"], "call-0");
    assert_eq!(
        answers[0].data["answer"],
        json!(neha_loop::tools::request_output("site-api-key"))
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::VaultSaved
                && event.data["request"] == json!(request))
            .count(),
        1
    );
    let step_one = events_of_run(&events, EventKind::RunStep, run)
        .into_iter()
        .find(|event| event.data["step"] == 1)
        .expect("the request's step completed");
    assert!(answers[0].seq < step_one.seq);

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    second.shutdown().await;
    local.provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_acting_user_answers_a_credential_request() {
    let (_dir, running, invite) = running().await;
    let (mut ada, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        text("saved"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut ada, base).await;
    let run = run_of(&submit(&mut ada, chat, "deploy", None).await);
    let shown = wait_status(&mut ada, run, "waiting").await;
    let acting = id_of(&shown["acting"]);
    let request = id_of(&pending_credential(&mut ada).await["request"]);

    let (_bob, bob_token) = add_joined_member(&running, "Bob").await;
    let mut bob = open_socket(&running, &bob_token).await;
    let listed = command(&mut bob, Id::new(), CommandCall::VaultList { chat: None }).await;
    assert!(
        listed["requests"].as_array().unwrap().is_empty(),
        "another User's request is not Bob's: {listed}"
    );
    let forbidden = try_command(
        &mut bob,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "bob-typed-this".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(forbidden, Err((ErrorCode::Forbidden, ref message)) if message.contains("acts for")),
        "{forbidden:?}"
    );
    let forbid_decline =
        try_command(&mut bob, Id::new(), CommandCall::VaultDecline { request }).await;
    assert!(
        matches!(forbid_decline, Err((ErrorCode::Forbidden, _))),
        "{forbid_decline:?}"
    );

    // Bob's attempts changed nothing.
    let listed = command(&mut ada, Id::new(), CommandCall::VaultList { chat: None }).await;
    assert_eq!(listed["requests"].as_array().unwrap().len(), 1);
    assert!(listed["entries"].as_array().unwrap().is_empty());
    assert_eq!(
        wait_status(&mut ada, run, "waiting").await["status"],
        "waiting"
    );

    // The acting User answers, once.
    let submitted = command(
        &mut ada,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "ada-typed-this".to_owned().into(),
        },
    )
    .await;
    assert_eq!(submitted["request"], json!(request));
    assert_eq!(submitted["run"], json!(run));
    let again = try_command(
        &mut ada,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "a-second-value".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(again, Err((ErrorCode::Conflict, ref message)) if message.contains("already answered")),
        "{again:?}"
    );
    let finished = wait_run(&mut ada, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(last_message(&mut ada, chat).await["text"], "saved");
    let events = live_record(&running).await;
    let saved: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultSaved)
        .collect();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].data["owner"], json!(acting));
    assert_eq!(saved[0].data["request"], json!(request));
    assert!(matches!(saved[0].author, Author::User(id) if id == acting));

    bob.close(None).await.unwrap();
    provider_task.abort();
    ada.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_credential_request_resumes_the_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        text("never reached"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "deploy", None).await);
    let shown = wait_status(&mut socket, run, "waiting").await;
    let acting = id_of(&shown["acting"]);
    let request = id_of(&pending_credential(&mut socket).await["request"]);

    let declined = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultDecline { request },
    )
    .await;
    assert_eq!(declined["request"], json!(request));
    assert_eq!(declined["run"], json!(run));

    let finished = wait_run(&mut socket, run).await;
    assert_eq!(
        finished["status"], "succeeded",
        "the decline ends the card, not the run"
    );
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "never reached"
    );

    let events = live_record(&running).await;
    let declined_event = events
        .iter()
        .find(|event| event.kind == EventKind::VaultDeclined)
        .expect("the decline is recorded");
    assert_eq!(
        declined_event.data,
        json!({"request": request, "run": run, "user": acting})
    );
    assert!(matches!(declined_event.author, Author::User(id) if id == acting));
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::VaultSaved),
        "a decline saves nothing"
    );
    let answer = "The user declined to provide the credential \"site-api-key\".";
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(answers.len(), 1, "the Bot's call reads the refusal");
    assert_eq!(answers[0].data["answer"], json!(answer));
    assert_eq!(
        events_of_run(&events, EventKind::RunStep, run).len(),
        2,
        "the declined step completes and the resumed Run records its next step"
    );
    assert!(started_actions(&running, run).await.is_empty());
    assert_eq!(
        recorded.lock().unwrap().len(),
        2,
        "the resumed run asks the Model for its next step"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(listed["entries"].as_array().unwrap().is_empty());
    assert!(listed["requests"].as_array().unwrap().is_empty());

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_request_that_breaks_a_rule_is_answered_and_changes_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tools(&[
            (
                "request_credential",
                json!({
                    "label": "Login",
                    "purpose": "Sign in",
                    "kind": "login",
                    "name": "site-login",
                }),
            ),
            (
                "request_credential",
                json!({
                    "label": "Token",
                    "purpose": "Use the API",
                    "kind": "secret",
                    "name": "neha-token",
                }),
            ),
        ]),
        tools(&[
            (
                "request_credential",
                json!({
                    "label": "Unknown",
                    "purpose": "Try a kind",
                    "kind": "password",
                    "name": "site-password",
                }),
            ),
            (
                "request_credential",
                json!({
                    "label": "Deploy",
                    "purpose": "Push",
                    "kind": "secret",
                    "name": "already-there",
                }),
            ),
        ]),
        tool("request_credential", json!({"label": 7})),
        text("all refused"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let existing = save_secret(
        &mut socket,
        "already-there",
        "Existing key",
        "Already saved",
        "existing-value",
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "ask for credentials", None).await);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(finished["actions"].as_array().unwrap().is_empty());
    assert_eq!(last_message(&mut socket, chat).await["text"], "all refused");

    let events = live_record(&running).await;
    assert!(
        events_of_run(&events, EventKind::VaultRequested, run).is_empty(),
        "a refused request shows no card"
    );
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(
        answers.len(),
        5,
        "each refused call is answered once: {answers:?}"
    );
    let answer = |call: &str| {
        answers
            .iter()
            .find(|event| event.data["call"] == call)
            .unwrap_or_else(|| panic!("no answer for {call}"))
            .data["answer"]
            .as_str()
            .expect("an answer text")
            .to_owned()
    };
    assert!(
        answer("call-0-0").contains("not available in this build"),
        "an unusable kind is refused: {}",
        answer("call-0-0")
    );
    assert!(
        answer("call-0-1").contains("reserved variable"),
        "a reserved variable is refused: {}",
        answer("call-0-1")
    );
    assert!(
        answer("call-1-0").contains("password"),
        "an unknown kind fails the parse and is refused: {}",
        answer("call-1-0")
    );
    assert!(
        answer("call-1-1").contains("already holds an entry"),
        "a taken name is refused: {}",
        answer("call-1-1")
    );
    assert!(
        answer("call-1-1").contains("replace"),
        "the refusal names the fix: {}",
        answer("call-1-1")
    );
    assert!(
        answer("call-2").contains("expected a string"),
        "a malformed request is refused: {}",
        answer("call-2")
    );
    let mut calls: Vec<&str> = answers
        .iter()
        .map(|event| event.data["call"].as_str().expect("a call identifier"))
        .collect();
    calls.sort_unstable();
    assert_eq!(
        calls,
        ["call-0-0", "call-0-1", "call-1-0", "call-1-1", "call-2"]
    );
    assert!(started_actions(&running, run).await.is_empty());

    // Nothing changed: the one entry is still there and no refused request
    // sealed a value.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry"], json!(existing));
    assert!(listed["requests"].as_array().unwrap().is_empty());
    let mut connection = sqlx::SqliteConnection::connect(
        running
            .test_fields()
            .home
            .db_path()
            .to_string_lossy()
            .as_ref(),
    )
    .await
    .unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault_values")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(rows, 1, "a refusal stores no value");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_entry_reaches_only_the_bots_it_names() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let value = "sk-one-bots-value";
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "only-a-api-key",
            }),
        ),
        tools(&[
            ("list_credentials", json!({})),
            (
                "shell",
                json!({"command": "printf '%s' \"$ONLY_A_API_KEY\""}),
            ),
        ]),
        text("A is done."),
        tools(&[
            ("list_credentials", json!({})),
            (
                "shell",
                json!({"command": "printf '%s' \"${ONLY_A_API_KEY-unset}\""}),
            ),
        ]),
        text("B is done."),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created_a = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot_a = id_of(&created_a["bot"]["id"]);
    let chat_a = id_of(&created_a["chat"]["id"]);
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let created_b = command(&mut socket, Id::new(), add_bot("Other", None)).await;
    let bot_b = id_of(&created_b["bot"]["id"]);
    let chat_b = id_of(&created_b["chat"]["id"]);
    assert_ne!(bot_a, bot_b);

    // Bot A asks; the User saves, and A's next step lists and uses the entry.
    let run_a = run_of(&submit(&mut socket, chat_a, "deploy", None).await);
    let shown = wait_status(&mut socket, run_a, "waiting").await;
    let acting = id_of(&shown["acting"]);
    let request = id_of(&pending_credential(&mut socket).await["request"]);
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: value.to_owned().into(),
        },
    )
    .await;
    let approval = id_of(&approval_for_run(&mut socket, run_a).await["approval"]);
    decide_approval(&mut socket, approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$ONLY_A_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.contains(&("ONLY_A_API_KEY".to_owned(), value.to_owned())),
        "the asking Bot's shell receives the entry: {env:?}"
    );
    reply_action(&mut device, id, ActionStatus::Succeeded, "ok").await;
    let finished_a = wait_run(&mut socket, run_a).await;
    assert_eq!(finished_a["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat_a).await["text"],
        "A is done."
    );

    // The saved entry names only the Bot that asked.
    let events = live_record(&running).await;
    let saved = events
        .iter()
        .find(|event| event.kind == EventKind::VaultSaved)
        .expect("the submitted entry");
    assert_eq!(saved.data["entry"], json!(request));
    assert_eq!(saved.data["owner"], json!(acting));
    assert_eq!(
        saved.data["bots"],
        json!({"chosen": [bot_a]}),
        "the entry names the Bot that asked"
    );
    let answers_a = events_of_run(&events, EventKind::VaultAnswered, run_a);
    assert_eq!(answers_a.len(), 2);
    let listing_a = answers_a
        .iter()
        .find(|event| event.data["call"] == "call-1-0")
        .expect("A's listing");
    assert!(
        listing_a.data["answer"]
            .as_str()
            .unwrap()
            .contains("only-a-api-key"),
        "{}",
        listing_a.data["answer"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::VaultUsed && event.data["bot"] == json!(bot_a))
            .count(),
        1,
        "A's action receives the entry"
    );

    // Bot B may not use the entry: its listing holds nothing and its shell never
    // sees the variable.
    let run_b = run_of(&submit(&mut socket, chat_b, "try the key", None).await);
    let finished_b = wait_run(&mut socket, run_b).await;
    assert_eq!(finished_b["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat_b).await["text"],
        "B is done."
    );
    let output_b = finished_b["actions"][0]["output"]
        .as_str()
        .expect("the shell's output");
    assert!(
        output_b.contains("unset"),
        "the shell of another Bot sees no variable: {output_b}"
    );
    assert!(
        !output_b.contains(value),
        "the shell of another Bot never sees the value: {output_b}"
    );
    let events = live_record(&running).await;
    let answers_b = events_of_run(&events, EventKind::VaultAnswered, run_b);
    assert_eq!(answers_b.len(), 1);
    assert_eq!(answers_b[0].data["call"], "call-3-0");
    assert_eq!(
        answers_b[0].data["answer"],
        "The Vault holds no entry you may use."
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::VaultUsed && event.data["bot"] == json!(bot_b))
            .count(),
        0,
        "B's action receives no entry"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["bots"], json!({"chosen": [bot_a]}));

    device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_credential_removes_the_entry_and_its_stored_value() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("delete_credential", json!({"name": "site-api-key"})),
        text("I forgot it."),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let value = "sk-forget-me-value";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Deploy key",
        "Push the release",
        value,
    )
    .await;
    assert_eq!(vault_row_count(&running, entry).await, 1);

    let run = run_of(&submit(&mut socket, chat, "forget the key", None).await);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "I forgot it."
    );

    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(
        listed["entries"].as_array().unwrap().is_empty(),
        "the forgotten entry is gone: {listed}"
    );
    assert_eq!(
        vault_row_count(&running, entry).await,
        0,
        "the entry's stored value is deleted with it"
    );

    let events = live_record(&running).await;
    let removed: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultRemoved)
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].data, json!({"entry": entry}));
    assert!(matches!(removed[0].author, Author::Bot(id) if id == bot));
    assert!(removed[0].acting.is_some());
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(answers.len(), 1);
    assert_eq!(
        answers[0].data["answer"],
        "Forgot the Vault entry \"site-api-key\"."
    );
    assert!(
        removed[0].seq < answers[0].seq,
        "the removal is recorded before its answer"
    );
    let event_values: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the record", value, &event_values);

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_credential_stops_reaching_later_actions() {
    let (_dir, running, invite) = running().await;
    let value = "sk-forgotten-mid-run-123";
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf '%s' \"$SITE_API_KEY\""})),
            tool("delete_credential", json!({"name": "site-api-key"})),
            tool("shell", json!({"command": "printf '%s' \"$SITE_API_KEY\""})),
            text("done"),
        ],
    )
    .await;
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "use then forget", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    // The first action receives the entry.
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), value.to_owned())),
        "the first action receives the entry: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("SITE_API_KEY={value}"),
    )
    .await;

    // The Bot forgets the entry between the two actions; the next action must
    // not receive it and its result is no longer scrubbed.
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected the second action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.iter().all(|(key, _)| key.starts_with("NEHA_")),
        "a forgotten entry reaches no later action: {env:?}"
    );
    assert!(!env.iter().any(|(key, _)| key == "SITE_API_KEY"));
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("SITE_API_KEY={value}"),
    )
    .await;

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    let events = live_record(&running).await;
    let finished_actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(finished_actions.len(), 2);
    assert_eq!(
        finished_actions[0].data["output"], "SITE_API_KEY=[redacted]",
        "the attached value is scrubbed from the first result"
    );
    assert_eq!(
        finished_actions[1].data["output"],
        format!("SITE_API_KEY={value}"),
        "an entry the Bot forgot no longer scrubs the record"
    );
    assert!(
        !finished_actions[1].data["output"]
            .as_str()
            .unwrap()
            .contains("[redacted]")
    );
    // The audit names the entry once, for the action that used it.
    let used: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .collect();
    assert_eq!(used.len(), 1, "only the first action used the entry");
    assert_eq!(used[0].data["entry"], json!(entry));
    let started = events_of_run(&events, EventKind::ActionStarted, run);
    assert_eq!(started.len(), 2);
    assert!(used[0].seq > started[0].seq && used[0].seq < finished_actions[0].seq);
    // The Bot's forget is recorded, and the sealed value is gone.
    assert!(events.iter().any(|event| {
        event.kind == EventKind::VaultRemoved && event.data["entry"] == json!(entry)
    }));
    assert_eq!(
        events_of_run(&events, EventKind::VaultAnswered, run).len(),
        1,
        "the Bot's forget is answered"
    );
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(listed["entries"].as_array().unwrap().is_empty());
    assert_eq!(
        vault_row_count(&running, entry).await,
        0,
        "the forgotten entry's value is discarded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_removed_from_settings_stops_reaching_a_waiting_runs_next_action() {
    let (_dir, running, invite) = running().await;
    let value = "sk-removed-while-waiting-77";
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf one"})),
            tool("shell", json!({"command": "printf two"})),
            text("done"),
        ],
    )
    .await;
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    // A rule makes the second action wait, so the owner can remove the entry
    // from Settings between the two actions of one run.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("printf two"),
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "use twice", None).await);
    let first_approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, first_approval, true, false).await;

    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf one".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), value.to_owned())),
        "the first action receives the entry: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {value}"),
    )
    .await;

    // The second action waits for its ask rule; the owner removes the entry.
    let second_approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    let removed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultRemove { entry },
    )
    .await;
    assert_eq!(removed["entry"], json!(entry));
    decide_approval(&mut local.socket, second_approval, true, false).await;

    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected the second action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf two".to_owned()
        }
    );
    assert!(
        env.iter().all(|(key, _)| key.starts_with("NEHA_")),
        "an entry removed from Settings reaches no later action: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {value}"),
    )
    .await;

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    let events = live_record(&running).await;
    let finished_actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(finished_actions.len(), 2);
    assert_eq!(
        finished_actions[0].data["output"], "printed [redacted]",
        "the attached value is scrubbed from the first result"
    );
    assert_eq!(
        finished_actions[1].data["output"],
        format!("printed {value}"),
        "an entry removed from Settings no longer scrubs the record"
    );
    let used: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .collect();
    assert_eq!(used.len(), 1, "only the first action used the entry");
    assert_eq!(used[0].data["entry"], json!(entry));
    // The removal is recorded before the second action starts.
    let removed_event = events
        .iter()
        .find(|event| event.kind == EventKind::VaultRemoved)
        .expect("the removal is recorded");
    assert_eq!(removed_event.data["entry"], json!(entry));
    let started = events_of_run(&events, EventKind::ActionStarted, run);
    assert_eq!(started.len(), 2);
    assert!(
        removed_event.seq < started[1].seq,
        "the entry was removed before the second action started"
    );
    assert_eq!(
        vault_row_count(&running, entry).await,
        0,
        "the removed entry's value is discarded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_submit_over_the_vault_limit_is_refused_and_leaves_the_run_waiting() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        text("never reached"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "deploy", None).await);
    let shown = wait_status(&mut socket, run, "waiting").await;
    let acting = id_of(&shown["acting"]);
    let request = id_of(&pending_credential(&mut socket).await["request"]);

    // The Vault fills while the card waits: seed it to its limit through the
    // record, which is the seam the command's limit check reads.
    let drafts: Vec<EventDraft> = (0..neha::vault::MAX_ENTRIES)
        .map(|index| {
            EventDraft::new(
                EventKind::VaultSaved,
                Author::User(acting),
                json!({
                    "entry": Id::new(),
                    "owner": acting,
                    "kind": "secret",
                    "name": format!("seed-{index}"),
                    "label": "Seeded entry",
                    "hint": "A seeded entry",
                    "bots": "all",
                    "request": null,
                    "replaced": null,
                }),
            )
            .acting(acting)
        })
        .collect();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed-vault-limit", drafts))
        .await
        .unwrap();

    // The save is refused before anything is sealed or written; the card stays
    // pending and the run still waits.
    let before = live_record(&running).await.len();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-over-limit-value".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Conflict, ref message)) if message.contains("most entries")),
        "{refused:?}"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let requests = listed["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "the card stays pending: {listed}");
    assert_eq!(requests[0]["request"], json!(request));
    assert_eq!(requests[0]["saved"], false);
    assert_eq!(requests[0]["declined"], false);
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting"
    );
    assert_eq!(
        vault_row_count(&running, request).await,
        0,
        "a refused save stores no value"
    );
    let after = live_record(&running).await;
    assert_eq!(after.len(), before, "a refused save records no event");
    assert!(events_of_run(&after, EventKind::VaultAnswered, run).is_empty());
    assert!(
        !after
            .iter()
            .any(|event| event.kind == EventKind::VaultSaved
                && event.data["entry"] == json!(request)),
        "the refused save records no entry"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_edits_a_vault_entry_and_the_listing_follows() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let value = "sk-edited-entry-value-123";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot = id_of(&created["bot"]["id"]);
    let other = command(&mut socket, Id::new(), add_bot("Other", None)).await;
    let other_bot = id_of(&other["bot"]["id"]);
    assert_ne!(bot, other_bot);
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);

    // A label-only edit keeps the recorded hint and Bots.
    let edited = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    assert_eq!(edited, json!({"entry": entry, "user": owner}));
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let shown = &listed["entries"][0];
    assert_eq!(shown["label"], json!("Production key"));
    assert_eq!(
        shown["hint"],
        json!("Call the site"),
        "an absent field keeps its recorded value"
    );
    assert_eq!(shown["bots"], json!("all"));
    assert_eq!(shown["name"], json!("site-api-key"));
    assert_eq!(shown["kind"], json!("secret"));
    assert_eq!(shown["entry"], json!(entry));

    // A hint-and-Bots edit keeps the edited label.
    let edited = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: Some("Push the release".to_owned()),
            bots: Some(VaultBots::Chosen(vec![bot])),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    assert_eq!(edited, json!({"entry": entry, "user": owner}));
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let shown = &listed["entries"][0];
    assert_eq!(
        shown["label"],
        json!("Production key"),
        "an absent label is kept"
    );
    assert_eq!(shown["hint"], json!("Push the release"));
    assert_eq!(shown["bots"], json!({"chosen": [bot]}));

    // The Bots may go back to every Bot.
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::All),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["bots"], json!("all"));

    // Each change is one event authored by the User, with no acting Bot, the
    // merged metadata, and the replacement mark; it never carries a value.
    let events = live_record(&running).await;
    let updates = events_of_kind(&events, EventKind::VaultUpdated);
    assert_eq!(updates.len(), 3, "one event per change");
    assert_eq!(
        updates[0].data,
        json!({
            "entry": entry,
            "owner": owner,
            "label": "Production key",
            "hint": "Call the site",
            "bots": "all",
            "value_replaced": false,
        })
    );
    assert_eq!(updates[1].data["label"], json!("Production key"));
    assert_eq!(updates[1].data["hint"], json!("Push the release"));
    assert_eq!(updates[1].data["bots"], json!({"chosen": [bot]}));
    assert_eq!(updates[2].data["bots"], json!("all"));
    for event in &updates {
        assert_eq!(event.author, Author::User(owner));
        assert!(
            event.acting.is_none(),
            "a Settings edit names no acting Bot"
        );
        assert_eq!(event.data["value_replaced"], json!(false));
        assert!(
            event.data.get("value").is_none(),
            "an update never carries a value"
        );
    }
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    assert_no_plaintext("the record", value, &record);
    for form in encoded_forms(value) {
        assert_no_plaintext("the record", &form, &record);
    }
    assert_not_on_disk(&running.server_home(), value);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_user_cannot_change_a_vault_entry() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let value = "sk-owner-only-value-88";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let sealed_before = stored_vault_ciphertext(&running, entry).await;
    let (_, member_token) = add_joined_member(&running, "Grace").await;
    let mut member = open_socket(&running, &member_token).await;

    // Another User's edit and replacement answer as if the entry did not exist.
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: Some("Mine".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let (code, message) = refused.expect_err("another User cannot edit the entry");
    assert_eq!(code, ErrorCode::NotFound);
    assert_eq!(message, "no such Vault entry");
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: Some("sk-someone-elses-value".to_owned().into()),
            secrets: None,
        },
    )
    .await;
    let (code, message) = refused.expect_err("another User cannot replace the value");
    assert_eq!(code, ErrorCode::NotFound);
    assert_eq!(message, "no such Vault entry");
    let listed = command(
        &mut member,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(
        listed["entries"].as_array().unwrap().is_empty(),
        "another User's Vault holds nothing"
    );

    // The entry is untouched in the projection and in the sealed store.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["label"], json!("Site API key"));
    assert_eq!(listed["entries"][0]["hint"], json!("Call the site"));
    assert_eq!(listed["entries"][0]["bots"], json!("all"));
    assert_eq!(
        stored_vault_ciphertext(&running, entry).await,
        sealed_before,
        "a refused replace changes no stored bytes"
    );
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(value.to_owned())
    );
    let events = live_record(&running).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::VaultUpdated),
        "a refused change records no update"
    );

    member.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_update_refuses_a_missing_entry_or_an_empty_change() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let value = "sk-unedited-value-77";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let unknown = Id::new();

    // An entry the caller's Vault does not hold, for either command.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry: unknown,
            label: Some("Nope".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let (code, message) = refused.expect_err("an unknown entry");
    assert_eq!(code, ErrorCode::NotFound);
    assert_eq!(message, "no such Vault entry");
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry: unknown,
            value: Some("sk-new-value".to_owned().into()),
            secrets: None,
        },
    )
    .await;
    let (code, message) = refused.expect_err("an unknown entry");
    assert_eq!(code, ErrorCode::NotFound);
    assert_eq!(message, "no such Vault entry");

    // A change that names no field is refused instead of recording nothing.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let (code, message) = refused.expect_err("an empty update");
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(
        message.contains("update a label, a hint, the values, or the Bots"),
        "{message}"
    );

    // A Chosen list names Bots the Space has; the typo is reported by its id.
    let missing = Id::new();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(vec![missing])),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let (code, message) = refused.expect_err("an unknown Bot");
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert_eq!(message, format!("no such Bot: {missing}"));

    // The refused changes left the entry as its owner saved it.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["label"], json!("Site API key"));
    assert_eq!(listed["entries"][0]["hint"], json!("Call the site"));
    assert_eq!(listed["entries"][0]["bots"], json!("all"));
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(value.to_owned())
    );
    let events = live_record(&running).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::VaultUpdated),
        "a refused change records no update"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_vault_value_reaches_the_next_action_and_hides_the_old_one() {
    let (_dir, running, invite) = running().await;
    let old = "sk-old-value-replaced-11";
    let new = "sk-new-value-in-place-22";
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf '%s' \"$SITE_API_KEY\""})),
            text("done"),
        ],
    )
    .await;
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        old,
    )
    .await;
    let old_generation = projected_generation(&running, entry).expect("the saved generation");
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);

    let run = run_of(&submit(&mut local.socket, local.chat, "use the current key", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    // The value is replaced while the run waits, before its action starts.
    let replaced = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: Some(new.to_owned().into()),
            secrets: None,
        },
    )
    .await;
    assert_eq!(replaced, json!({"entry": entry, "user": owner}));
    let new_generation = projected_generation(&running, entry).expect("the replacement generation");
    assert_ne!(
        new_generation, old_generation,
        "a replacement activates a new generation"
    );
    assert_eq!(
        vault_row_count(&running, entry).await,
        1,
        "the replacement keeps one current row"
    );
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(new.to_owned()),
        "the sealed store holds the new value"
    );
    assert_not_on_disk(&running.server_home(), old);

    decide_approval(&mut local.socket, approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), new.to_owned())),
        "the next action receives the new value: {env:?}"
    );
    assert!(
        !env.iter().any(|(_, value)| value == old),
        "the old value is no longer delivered: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {new}"),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    // The result carries the marker for the new value; the record keeps the
    // metadata and the replacement mark, never a value.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions[0].data["output"],
        json!("printed [redacted]"),
        "the new value is scrubbed from the result"
    );
    let update = events_of_kind(&events, EventKind::VaultUpdated);
    assert_eq!(update.len(), 1);
    let named = update[0].data["sealed"].clone();
    assert_eq!(
        named,
        json!(new_generation),
        "the record names the generation it activates"
    );
    assert_eq!(
        update[0].data,
        json!({
            "entry": entry,
            "owner": owner,
            "label": "Site API key",
            "hint": "Call the site",
            "bots": "all",
            "value_replaced": true,
            "sealed": named,
        })
    );
    assert!(
        update[0].data.get("value").is_none(),
        "the replacement record carries no value"
    );
    assert_eq!(update[0].author, Author::User(owner));
    let used = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed && event.data["entry"] == json!(entry))
        .count();
    assert_eq!(used, 1, "the action used the entry");

    // Neither the old nor the new value enters the record or the Model's
    // requests; only the sealed store holds the new value.
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    for secret in [old, new] {
        assert_no_plaintext("the record", secret, &record);
        for form in encoded_forms(secret) {
            assert_no_plaintext("the record", &form, &record);
        }
    }
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the Model answered the shell");
        let body = requests[1].to_string();
        assert!(body.contains("printed [redacted]"), "{body}");
        for secret in [old, new] {
            assert!(
                !body.contains(secret),
                "the Model's request never carries a value: {body}"
            );
        }
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_switches_the_sealed_generation() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let old = "sk-generation-old-11";
    let new = "sk-generation-new-22";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        old,
    )
    .await;
    let old_generation = projected_generation(&running, entry).expect("the saved generation");
    assert_eq!(
        vault_row_count(&running, entry).await,
        1,
        "a save writes one current row"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);

    let replaced = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: Some(new.to_owned().into()),
            secrets: None,
        },
    )
    .await;
    assert_eq!(replaced, json!({"entry": entry, "user": owner}));
    let new_generation = projected_generation(&running, entry).expect("the replacement generation");
    assert_ne!(
        new_generation, old_generation,
        "the committed record selects a new generation"
    );
    assert_eq!(vault_row_count(&running, entry).await, 1);
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(new.to_owned())
    );

    // A metadata edit names no bytes, so the generation stays the same.
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: Some("Renamed API key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    assert_eq!(
        projected_generation(&running, entry),
        Some(new_generation),
        "a metadata edit keeps the active generation"
    );
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(new.to_owned())
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_reads_the_stored_value_the_record_names() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let value = "sk-restart-value-111";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let generation = projected_generation(&running, entry).expect("the saved generation");
    let home = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(&home), 0).await.unwrap();
    assert_eq!(projected_generation(&restarted, entry), Some(generation));
    assert_eq!(
        projected_vault_value(&restarted, entry).await,
        Some(value.to_owned())
    );
    assert_eq!(vault_row_count(&restarted, entry).await, 1);
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_file_is_ignored_after_a_restart() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let current = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        "sk-current-value",
    )
    .await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);
    let legacy = seed_legacy_vault_entry(&running, owner, "legacy-api-key").await;
    let home = running.server_home();
    let legacy_file = home.join("secrets").join(format!("vault-{legacy}.key"));
    std::fs::write(&legacy_file, b"old sealed value").unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(&home), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let readable = |name: &str| {
        listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap()["readable"]
            .clone()
    };
    assert_eq!(readable("site-api-key"), json!(true));
    assert_eq!(readable("legacy-api-key"), json!(false));
    assert_eq!(projected_generation(&restarted, legacy), None);
    assert_eq!(projected_vault_value(&restarted, legacy).await, None);
    assert_eq!(
        projected_vault_value(&restarted, current).await,
        Some("sk-current-value".to_owned())
    );
    assert!(legacy_file.exists(), "the ignored old file is not deleted");
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_entry_leaves_no_stored_value() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        "sk-removed-value",
    )
    .await;
    assert_eq!(vault_row_count(&running, entry).await, 1);

    command(&mut socket, Id::new(), CommandCall::VaultRemove { entry }).await;

    assert_eq!(vault_row_count(&running, entry).await, 0);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_baseline_vault_client_never_receives_the_generation_reference() {
    let (_dir, running, invite) = running().await;
    let (mut admin, token) = admin(&running, &invite).await;
    let first = save_secret(
        &mut admin,
        "first-api-key",
        "First API key",
        "Call the first site",
        "sk-first-baseline-value",
    )
    .await;

    // Catch-up: a subscriber that declared only the original `vault`
    // capability reads the published shape, which rejects unknown keys.
    let mut baseline = open_socket_with(&running, &token, &["vault"]).await;
    subscribe(&mut baseline).await;
    let (catch_up, event) = next_vault_saved(&mut baseline, first).await;
    assert!(catch_up, "the first entry arrives in the catch-up snapshot");
    assert!(
        event.data.get("sealed").is_none(),
        "a baseline reader never sees the generation: {}",
        event.data
    );
    serde_json::from_value::<BaselineVaultSaved>(event.data.clone())
        .expect("the published decoder accepts the projected save");

    // A caller that named `vault_update` reads the generation in catch-up.
    let mut capable = open_socket_with(&running, &token, &["vault", "vault_update"]).await;
    subscribe(&mut capable).await;
    let (catch_up, event) = next_vault_saved(&mut capable, first).await;
    assert!(catch_up);
    assert!(
        event.data["sealed"].is_string(),
        "a capable reader sees the generation: {}",
        event.data
    );

    // Live: the same two subscribers receive a save that happens now.
    let second = save_secret(
        &mut admin,
        "second-api-key",
        "Second API key",
        "Call the second site",
        "sk-second-baseline-value",
    )
    .await;
    let (catch_up, event) = next_vault_saved(&mut baseline, second).await;
    assert!(!catch_up, "the second entry arrives as a live event");
    assert!(
        event.data.get("sealed").is_none(),
        "a baseline reader never sees the live generation: {}",
        event.data
    );
    serde_json::from_value::<BaselineVaultSaved>(event.data.clone())
        .expect("the published decoder accepts the live save");
    let (catch_up, event) = next_vault_saved(&mut capable, second).await;
    assert!(!catch_up);
    assert_eq!(
        event.data["sealed"],
        json!(projected_generation(&running, second).unwrap())
    );

    baseline.close(None).await.unwrap();
    capable.close(None).await.unwrap();
    admin.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bots_change_mid_run_changes_the_next_actions_environment() {
    let (_dir, running, invite) = running().await;
    let value = "sk-bots-mid-run-value-9";
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf one"})),
            tool("shell", json!({"command": "printf two"})),
            tool("shell", json!({"command": "printf three"})),
            text("done"),
        ],
    )
    .await;
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);
    let other = command(&mut local.socket, Id::new(), add_bot("Other", None)).await;
    let other_bot = id_of(&other["bot"]["id"]);
    assert_ne!(local.bot, other_bot);
    // Ask rules make the second and third actions wait, so the owner can edit
    // the entry's Bots between them.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("printf two"),
            None,
        ),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("printf three"),
            None,
        ),
    )
    .await;

    let run = run_of(&submit(&mut local.socket, local.chat, "use it thrice", None).await);
    let first_approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, first_approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf one".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), value.to_owned())),
        "the first action receives the entry: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {value}"),
    )
    .await;

    // The second action waits; the owner takes the entry away from this Bot.
    let second_approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    let edited = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(vec![other_bot])),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    assert_eq!(edited, json!({"entry": entry, "user": owner}));
    decide_approval(&mut local.socket, second_approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected the second action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf two".to_owned()
        }
    );
    assert!(
        env.iter().all(|(key, _)| key.starts_with("NEHA_")),
        "a Bots edit removed the entry from the next action: {env:?}"
    );
    assert!(!env.iter().any(|(key, _)| key == "SITE_API_KEY"));
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {value}"),
    )
    .await;

    // The third action waits; the owner gives the entry back.
    let third_approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    let edited = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(vec![local.bot])),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    assert_eq!(edited, json!({"entry": entry, "user": owner}));
    decide_approval(&mut local.socket, third_approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected the third action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf three".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), value.to_owned())),
        "restoring the Bot brings the entry back: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {value}"),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    // The action that carried the entry scrubs its result; the one after the
    // Bot lost the entry still scrubs it, because the Computer was already
    // exposed to the value; the last one scrubs it again.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 3);
    assert_eq!(actions[0].data["output"], json!("printed [redacted]"));
    assert_eq!(
        actions[1].data["output"],
        json!("printed [redacted]"),
        "a value the Computer was exposed to stays scrubbed after the Bot loses the entry"
    );
    assert_eq!(actions[2].data["output"], json!("printed [redacted]"));
    // The audit marks only the actions that carried the entry, and the edits
    // were recorded before the actions they changed.
    let started = events_of_run(&events, EventKind::ActionStarted, run);
    assert_eq!(started.len(), 3);
    let used: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed && event.data["entry"] == json!(entry))
        .collect();
    assert_eq!(used.len(), 2, "two actions used the entry");
    assert_eq!(used[0].data["bot"], json!(local.bot));
    assert_eq!(used[1].data["bot"], json!(local.bot));
    assert!(
        !used
            .iter()
            .any(|event| event.seq > started[1].seq && event.seq < actions[1].seq),
        "the action without the entry records no use"
    );
    let updates = events_of_kind(&events, EventKind::VaultUpdated);
    assert_eq!(updates.len(), 2);
    assert!(
        updates[0].seq < started[1].seq,
        "the first Bots edit precedes the second action"
    );
    assert!(
        updates[1].seq < started[2].seq,
        "the second Bots edit precedes the third action"
    );
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(
        listed["entries"][0]["bots"],
        json!({"chosen": [local.bot]}),
        "the listing shows the restored Bots"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_update_and_replace_replay_their_recorded_results() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let old = "sk-replayed-old-value-33";
    let new = "sk-replayed-new-value-44";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        old,
    )
    .await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);

    // The same update id and payload answers with the recorded result, once.
    let update_call = CommandCall::VaultUpdate(VaultUpdate {
        entry,
        label: Some("Replayed label".to_owned()),
        hint: None,
        bots: None,
        values: None,
        expected_bots: None,
    });
    let update_id = Id::new();
    let first = command(&mut socket, update_id, update_call.clone()).await;
    assert_eq!(first, json!({"entry": entry, "user": owner}));
    let second = command(&mut socket, update_id, update_call).await;
    assert_eq!(second, first, "a recorded update replays its result");
    let events = live_record(&running).await;
    assert_eq!(
        events_of_kind(&events, EventKind::VaultUpdated).len(),
        1,
        "a replayed update records no second event"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["label"], json!("Replayed label"));

    // The same replace id and payload answers with the recorded result and
    // seals nothing again.
    let replace_call = CommandCall::VaultReplace {
        entry,
        value: Some(new.to_owned().into()),
        secrets: None,
    };
    let replace_id = Id::new();
    let first = command(&mut socket, replace_id, replace_call.clone()).await;
    assert_eq!(first, json!({"entry": entry, "user": owner}));
    let replaced_generation =
        projected_generation(&running, entry).expect("the replacement generation");
    let sealed_after_replace = stored_vault_ciphertext(&running, entry).await;
    let second = command(&mut socket, replace_id, replace_call).await;
    assert_eq!(second, first, "a recorded replacement replays its result");
    assert_eq!(
        stored_vault_ciphertext(&running, entry).await,
        sealed_after_replace,
        "a replayed replacement changes no stored bytes"
    );
    let events = live_record(&running).await;
    let updates = events_of_kind(&events, EventKind::VaultUpdated);
    assert_eq!(updates.len(), 2, "one update and one replacement");
    assert_eq!(updates[0].data["value_replaced"], json!(false));
    assert_eq!(updates[1].data["value_replaced"], json!(true));
    assert_eq!(updates[1].data["entry"], json!(entry));
    assert_eq!(updates[1].data["sealed"], json!(replaced_generation));
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(new.to_owned())
    );
    assert_not_on_disk(&running.server_home(), old);
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    for secret in [old, new] {
        assert_no_plaintext("the record", secret, &record);
        for form in encoded_forms(secret) {
            assert_no_plaintext("the record", &form, &record);
        }
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_vault_entry_is_left_out_of_an_action() {
    let (_dir, running, invite) = running().await;
    let healthy = "sk-healthy-value-101";
    let damaged = "sk-damaged-value-202";
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "shell",
                json!({
                    "command": "printf '%s' \"${HEALTHY_KEY-unset}:${DAMAGED_KEY-unset}\"",
                }),
            ),
            text("done"),
        ],
    )
    .await;
    let healthy_entry = save_secret(
        &mut local.socket,
        "healthy-key",
        "Healthy key",
        "Call the site",
        healthy,
    )
    .await;
    let damaged_entry = save_secret(
        &mut local.socket,
        "damaged-key",
        "Damaged key",
        "Call the other site",
        damaged,
    )
    .await;
    // The damaged entry's sealed generation is gone, so delivery cannot read it.
    lose_named_generation(&running, damaged_entry).await;
    assert_eq!(projected_vault_value(&running, damaged_entry).await, None);

    // The run starts: an unreadable entry stops neither the start nor the run.
    let run = run_of(&submit(&mut local.socket, local.chat, "use both keys", None).await);
    let waiting = wait_status(&mut local.socket, run, "waiting").await;
    assert_eq!(waiting["status"], json!("waiting"), "{waiting}");
    assert!(
        waiting["error"].is_null(),
        "the start does not fail: {waiting}"
    );
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    // The action carries the healthy variable and leaves the unreadable one out.
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"${HEALTHY_KEY-unset}:${DAMAGED_KEY-unset}\"".to_owned()
        }
    );
    assert!(
        env.contains(&("HEALTHY_KEY".to_owned(), healthy.to_owned())),
        "the healthy entry is delivered: {env:?}"
    );
    assert!(
        !env.iter().any(|(key, _)| key == "DAMAGED_KEY"),
        "the unreadable entry's variable is left out: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("HEALTHY_KEY={healthy} DAMAGED_KEY=unset"),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    // The recorded result scrubs the delivered value and never held the other.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["status"], json!("succeeded"));
    assert_eq!(
        actions[0].data["output"],
        json!("HEALTHY_KEY=[redacted] DAMAGED_KEY=unset"),
        "only the delivered value is scrubbed"
    );
    // The audit names only the entry the action carried.
    let used: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .collect();
    assert_eq!(used.len(), 1, "only the healthy entry is used");
    assert_eq!(used[0].data["entry"], json!(healthy_entry));
    assert!(
        !used
            .iter()
            .any(|event| event.data["entry"] == json!(damaged_entry)),
        "the unreadable entry records no use"
    );

    // The Model sees the healthy result, scrubbed, and no error at all.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let body = requests[1].to_string();
        assert!(body.contains("HEALTHY_KEY=[redacted]"), "{body}");
        assert!(!body.contains(healthy), "{body}");
        assert!(!body.contains(damaged), "{body}");
        assert!(
            !body.contains("could not read"),
            "no unreadable-entry error reaches the Model: {body}"
        );
    }
    // Neither value enters the record, and neither plaintext is on disk.
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    for secret in [healthy, damaged] {
        assert_no_plaintext("the record", secret, &record);
        for form in encoded_forms(secret) {
            assert_no_plaintext("the record", &form, &record);
        }
        assert_not_on_disk(&running.server_home(), secret);
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn vault_list_reports_which_vault_values_it_can_read() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let healthy = save_secret(
        &mut socket,
        "healthy-key",
        "Healthy key",
        "Call the site",
        "sk-readable-value-11",
    )
    .await;
    let missing = save_secret(
        &mut socket,
        "missing-key",
        "Missing key",
        "Call the site",
        "sk-missing-value-22",
    )
    .await;
    let corrupt = save_secret(
        &mut socket,
        "corrupt-key",
        "Corrupt key",
        "Call the site",
        "sk-corrupt-value-33",
    )
    .await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let owner = id_of(&listed["entries"][0]["owner"]);
    lose_named_generation(&running, missing).await;
    corrupt_named_generation(&running, corrupt).await;
    let legacy = seed_legacy_vault_entry(&running, owner, "legacy-key").await;

    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let entries = listed["entries"].as_array().expect("the listing").clone();
    assert_eq!(entries.len(), 4, "every entry is listed: {listed}");
    let by_name = |name: &str| {
        entries
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is listed: {listed}"))
            .clone()
    };
    assert_eq!(by_name("healthy-key")["readable"], json!(true));
    assert_eq!(by_name("missing-key")["readable"], json!(false));
    assert_eq!(by_name("corrupt-key")["readable"], json!(false));
    assert_eq!(
        by_name("legacy-key")["readable"],
        json!(false),
        "a legacy record whose file is gone is unreadable"
    );
    // The flag is the whole signal: no value, generation, reason, or error.
    assert_eq!(by_name("healthy-key")["entry"], json!(healthy));
    assert_eq!(by_name("missing-key")["entry"], json!(missing));
    assert_eq!(by_name("corrupt-key")["entry"], json!(corrupt));
    assert_eq!(by_name("legacy-key")["entry"], json!(legacy));
    let shown = serde_json::to_string(&listed).unwrap();
    for secret in [
        "sk-readable-value-11",
        "sk-missing-value-22",
        "sk-corrupt-value-33",
    ] {
        assert!(
            !shown.contains(secret),
            "the listing holds no value: {shown}"
        );
    }
    for generation in [
        projected_generation(&running, missing),
        projected_generation(&running, corrupt),
    ]
    .into_iter()
    .flatten()
    {
        assert!(
            !shown.contains(&generation.to_string()),
            "the listing holds no generation: {shown}"
        );
    }
    assert!(!shown.contains("sealed"), "{shown}");
    assert!(!shown.contains("reason"), "{shown}");
    assert!(!shown.contains("error"), "{shown}");
    for entry in &entries {
        let mut keys: Vec<&str> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "bots",
                "entry",
                "ephemeral_run",
                "hint",
                "kind",
                "label",
                "last_used",
                "name",
                "owner",
                "readable",
                "schema",
                "template",
                "values",
                "variables",
            ],
            "the listing names metadata, the shape's public values, and the flag: {entry}"
        );
    }
    assert_eq!(
        projected_vault_value(&running, healthy).await,
        Some("sk-readable-value-11".to_owned())
    );
    assert_eq!(projected_vault_value(&running, missing).await, None);
    assert_eq!(projected_vault_value(&running, corrupt).await, None);
    assert_eq!(projected_vault_value(&running, legacy).await, None);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_call_that_selects_an_unreadable_entry_refuses_before_the_server() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let value = "sk-mcp-unreadable-value-44";
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    lose_named_generation(&running, entry).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "the answer"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);

    // The action fails value-free before the server sees a call.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["status"], json!("failed"));
    let error = actions[0].data["error"].as_str().expect("the refusal");
    assert_eq!(
        error, "I could not read the Vault entry \"site-api-key\".",
        "the refusal names the entry, not a value"
    );
    assert!(!error.contains(value), "{error}");
    {
        let seen = log.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|message| message["method"] == "tools/call")
                .count(),
            0,
            "the server is never called with a partial scrubber"
        );
    }
    // The Model reads the value-free failure, not a value.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the loop continued after the failure");
        let body = requests[1].to_string();
        assert!(body.contains("could not read the Vault entry"), "{body}");
        assert!(!body.contains(value), "{body}");
    }
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    assert_no_plaintext("the record", value, &record);
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::VaultUsed),
        "a refused call records no use"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_replace_repairs_an_unreadable_entry() {
    let (_dir, running, invite) = running().await;
    let old = "sk-broken-old-555";
    let new = "sk-repaired-new-666";
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf '%s' \"$SITE_API_KEY\""})),
            text("done"),
        ],
    )
    .await;
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        old,
    )
    .await;
    let old_generation = projected_generation(&running, entry).expect("the saved generation");
    corrupt_named_generation(&running, entry).await;
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(
        listed["entries"][0]["readable"],
        json!(false),
        "a corrupt value shows needs attention"
    );
    // The replacement lands while the run waits for its action's approval.
    let run = run_of(&submit(&mut local.socket, local.chat, "use the key", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    let replaced = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: Some(new.to_owned().into()),
            secrets: None,
        },
    )
    .await;
    let owner = id_of(&replaced["user"]);
    assert_eq!(replaced["entry"], json!(entry));
    let new_generation = projected_generation(&running, entry).expect("the repaired generation");
    assert_ne!(
        new_generation, old_generation,
        "a repair is a new generation"
    );
    assert_eq!(
        vault_row_count(&running, entry).await,
        1,
        "the entry holds only the repaired value"
    );
    let listed = command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["readable"], json!(true));
    assert_eq!(listed["entries"][0]["owner"], json!(owner));
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(new.to_owned())
    );

    // The next action receives the repaired value, not the old one.
    decide_approval(&mut local.socket, approval, true, false).await;
    let (id, action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned()
        }
    );
    assert!(
        env.contains(&("SITE_API_KEY".to_owned(), new.to_owned())),
        "the repaired value reaches the next action: {env:?}"
    );
    assert!(
        !env.iter().any(|(_, value)| value == old),
        "the broken value is never delivered: {env:?}"
    );
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &format!("printed {new}"),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    // The record and the Model's requests carry the scrubbed repaired value and
    // neither plaintext value, and the repair is recorded as one replacement.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["output"], json!("printed [redacted]"));
    let updates: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUpdated)
        .collect();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].data["value_replaced"], json!(true));
    assert_eq!(updates[0].data["sealed"], json!(new_generation));
    let record: Vec<Value> = events.iter().map(|event| event.data.clone()).collect();
    for secret in [old, new] {
        assert_no_plaintext("the record", secret, &record);
        for form in encoded_forms(secret) {
            assert_no_plaintext("the record", &form, &record);
        }
    }
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let body = requests[1].to_string();
        assert!(body.contains("printed [redacted]"), "{body}");
        assert!(!body.contains(old), "{body}");
        assert!(!body.contains(new), "{body}");
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn vault_list_reports_a_chats_answered_and_pending_requests() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "First key",
                "purpose": "Call the first site",
                "kind": "secret",
                "name": "first-key",
            }),
        ),
        text("first saved"),
        tool(
            "request_credential",
            json!({
                "label": "Second key",
                "purpose": "Call the second site",
                "kind": "secret",
                "name": "second-key",
            }),
        ),
        text("second declined"),
        tool(
            "request_credential",
            json!({
                "label": "Third key",
                "purpose": "Call the third site",
                "kind": "secret",
                "name": "third-key",
            }),
        ),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let second_bot = command(&mut socket, Id::new(), add_bot("Second", None)).await;
    let other_chat = id_of(&second_bot["chat"]["id"]);

    // One request the User saves, one declined, one still pending on another
    // Chat.
    let first_run = run_of(&submit(&mut socket, chat, "first", None).await);
    wait_status(&mut socket, first_run, "waiting").await;
    let first_request = id_of(&pending_credential(&mut socket).await["request"]);
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request: first_request,
            value: "sk-first-value".to_owned().into(),
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );

    let second_run = run_of(&submit(&mut socket, chat, "second", None).await);
    wait_status(&mut socket, second_run, "waiting").await;
    let second_request = id_of(&pending_credential(&mut socket).await["request"]);
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultDecline {
            request: second_request,
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded",
        "a decline resumes the Run, which answers its call and finishes"
    );

    let third_run = run_of(&submit(&mut socket, other_chat, "third", None).await);
    wait_status(&mut socket, third_run, "waiting").await;
    let third_request = id_of(&pending_credential(&mut socket).await["request"]);

    // With the Chat, the caller sees every card it answered and what became of
    // it.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: Some(chat) },
    )
    .await;
    let requests = listed["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 2, "{listed}");
    for (index, (request, run, saved, declined)) in [
        (first_request, first_run, true, false),
        (second_request, second_run, false, true),
    ]
    .into_iter()
    .enumerate()
    {
        let view = &requests[index];
        assert_eq!(view["request"], json!(request));
        assert_eq!(view["run"], json!(run));
        assert_eq!(view["chat"], json!(chat));
        assert_eq!(view["saved"], json!(saved));
        assert_eq!(view["declined"], json!(declined));
        assert!(view["bot"].is_string());
        assert!(view["kind"].is_string());
        assert!(view["name"].is_string());
        assert!(view["label"].is_string());
        assert!(view["purpose"].is_string());
        assert!(view["replace"].is_null());
    }
    // Without the Chat only the requests still waiting come back.
    let pending = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let pending_requests = pending["requests"].as_array().unwrap();
    assert_eq!(pending_requests.len(), 1, "{pending}");
    assert_eq!(pending_requests[0]["request"], json!(third_request));
    assert_eq!(pending_requests[0]["chat"], json!(other_chat));
    assert_eq!(pending_requests[0]["saved"], false);
    assert_eq!(pending_requests[0]["declined"], false);
    // Another Chat's answered list is separate, and an unknown Chat is empty.
    let other = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList {
            chat: Some(other_chat),
        },
    )
    .await;
    assert_eq!(other["requests"].as_array().unwrap().len(), 1);
    assert_eq!(other["requests"][0]["request"], json!(third_request));
    let unknown = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList {
            chat: Some(Id::new()),
        },
    )
    .await;
    assert!(unknown["requests"].as_array().unwrap().is_empty());
    // The entries are the caller's Vault, whichever Chat is named.
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], "first-key");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scrubbing_duplicate_and_overlapping_secrets_stays_bounded() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "print the values"})),
            text("done"),
        ],
    )
    .await;
    let long = "sk-long-scrub-value";
    let duplicate = "dup-sentinel-777";
    let outer = "nest-outer-888";
    let inner = "nest-outer-888-more";
    // Duplicate values across entries, one value nested inside another, and
    // short values that are substrings of the marker itself.
    for (index, value) in [long, duplicate, duplicate, outer, inner, "red", "act"]
        .into_iter()
        .enumerate()
    {
        save_secret(
            &mut local.socket,
            &format!("scrub-{index}"),
            "Scrub entry",
            "A scrubbed value",
            value,
        )
        .await;
    }
    let run = run_of(&submit(&mut local.socket, local.chat, "scrub", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    let repeated = vec![long; 100].join(" ");
    let output = format!("{repeated} {duplicate} {duplicate} {inner} {outer} red act");
    let markers = vec!["[redacted]"; 100].join(" ");
    let expected =
        format!("{markers} [redacted] [redacted] [redacted] [redacted] [redacted] [redacted]");
    let (id, action, _env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    assert_eq!(
        action,
        WireAction::Shell {
            command: "print the values".to_owned()
        }
    );
    reply_action(&mut local.device, id, ActionStatus::Succeeded, &output).await;

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    let events = live_record(&running).await;
    let finished_actions = events_of_run(&events, EventKind::ActionFinished, run);
    let recorded_output = finished_actions[0].data["output"]
        .as_str()
        .expect("the recorded output");
    // Each occurrence is replaced once, in a single pass over the text as it
    // was: a duplicate does not add a marker, a nested value yields one marker
    // for the longer match, and the short values cannot rewrite the marker.
    assert_eq!(
        recorded_output, expected,
        "the values are replaced once in one pass: {recorded_output}"
    );
    assert_eq!(recorded_output.matches("[redacted]").count(), 106);
    assert_eq!(recorded_output.len(), expected.len());
    assert!(
        recorded_output.len() <= output.len(),
        "redaction stays bounded: {} > {}",
        recorded_output.len(),
        output.len()
    );
    for value in [long, duplicate, outer, inner] {
        assert!(
            !recorded_output.contains(value),
            "{value:?} left in {recorded_output}"
        );
    }
    assert!(
        !recorded_output.contains("[red[redacted]ed]"),
        "a short value never rewrites the marker: {recorded_output}"
    );
    assert_eq!(finished["actions"][0]["output"], recorded_output);

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_fifteen_database_upgrades_with_writable_vault_values() {
    use sqlx::Connection as _;
    use sqlx::sqlite::SqliteConnectOptions;

    let (_dir, running, invite) = running().await;
    let (_socket, _token) = admin(&running, &invite).await;
    let home = running.server_home();
    running.shutdown().await;
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(Home::open(&home).unwrap().db_path()),
    )
    .await
    .unwrap();
    sqlx::query("DROP TABLE vault_values")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 15")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    let restarted = crate::start(test_home(&home), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let entry = save_secret(
        &mut socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        "sk-upgraded-value",
    )
    .await;
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["entry"], json!(entry));
    assert_eq!(listed["entries"][0]["readable"], json!(true));
    assert_eq!(vault_row_count(&restarted, entry).await, 1);
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn run_token_encoded_forms_and_bot_page_saves_are_scrubbed() {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "echo run token forms"})),
            tool("shell", json!({"command": "echo after corrupt"})),
            text("done"),
        ],
    )
    .await;
    let vault_secret = "vault/page+secret-42";
    let page_entry = save_secret(
        &mut local.socket,
        "page-secret",
        "Page secret",
        "Secret for page test",
        vault_secret,
    )
    .await;

    let run = run_of(&submit(&mut local.socket, local.chat, "run", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    let (id, _action, env) = match next_host_frame(&mut local.device).await {
        HostFrame::Action {
            id, action, env, ..
        } => (id, action, env),
        other => panic!("expected an action, got {other:?}"),
    };
    let bot_token = env
        .iter()
        .find(|(k, _)| k == "NEHA_BOT_TOKEN")
        .map(|(_, v)| v.clone())
        .expect("NEHA_BOT_TOKEN is delivered to the shell action");

    // While the run is live, exercise the `NEHA_BOT_TOKEN`-authenticated Page
    // save endpoint with both `NEHA_BOT_TOKEN` and the Vault secret in plain
    // and encoded forms.
    let token_b64 = STANDARD.encode(&bot_token);
    let token_embedded = STANDARD.encode(format!("x:{bot_token}"));
    let token_urlsafe = URL_SAFE_NO_PAD.encode(&bot_token);
    // `NEHA_BOT_TOKEN` is URL-safe base64 (all RFC 3986 unreserved chars), so
    // also exercise arbitrary lowercase `%xx` encoding of every byte on
    // `bot_page_create` (which must deterministically refuse the unredactable
    // residual encoding) alongside lowercase `%xx` scrubbing of `vault_secret`.
    let token_hex_all: String = bot_token
        .bytes()
        .map(|byte| format!("%{byte:02x}"))
        .collect();
    let vault_pct = percent_encoded(vault_secret).to_ascii_lowercase();

    let refused_page = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Bad".to_owned()),
        ])
        .bearer_auth(&bot_token)
        .body(format!("<h1>{token_hex_all}</h1>"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        refused_page.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "arbitrary %xx-encoded NEHA_BOT_TOKEN must be refused on bot page save"
    );

    let page_resp: serde_json::Value = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", format!("Report {vault_secret}")),
        ])
        .bearer_auth(&bot_token)
        .body(format!(
            "<h1>Page {bot_token} {token_b64} {vault_secret} {vault_pct}</h1>"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page_id: Id = serde_json::from_value(page_resp["page"].clone()).unwrap();

    // Now finish the shell action returning `NEHA_BOT_TOKEN` in plain,
    // standard base64, embedded base64, and URL-safe base64, plus `vault_secret`
    // in lowercase `%xx`.
    let output = format!(
        "plain={bot_token} b64={token_b64} emb={token_embedded} url={token_urlsafe} vpct={vault_pct}"
    );
    reply_action(&mut local.device, id, ActionStatus::Succeeded, &output).await;

    // On the second action, corrupt the already-delivered Vault entry and
    // verify `bot_write_scrubber` fails closed (503) on Bot HTTP writes rather
    // than silently writing unverified content.
    let (id2, env2) = match next_host_frame(&mut local.device).await {
        HostFrame::Action { id, env, .. } => (id, env),
        other => panic!("expected second action, got {other:?}"),
    };
    let bot_token2 = env2
        .iter()
        .find(|(k, _)| k == "NEHA_BOT_TOKEN")
        .map(|(_, v)| v.clone())
        .expect("second action carries NEHA_BOT_TOKEN");
    corrupt_named_generation(&running, page_entry).await;

    let failed_page = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Unverified".to_owned()),
        ])
        .bearer_auth(&bot_token2)
        .body("<h1>hello</h1>")
        .send()
        .await
        .unwrap();
    assert_eq!(
        failed_page.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        "unreadable delivered Vault entry must fail closed on bot page create"
    );

    let failed_message = reqwest::Client::new()
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&bot_token2)
        .json(&json!({"text": "unverified message"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        failed_message.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        "unreadable delivered Vault entry must fail closed on bot message post"
    );

    reply_action(&mut local.device, id2, ActionStatus::Succeeded, "done").await;

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");

    let events = live_record(&running).await;
    let recorded = serde_json::to_string(&events).unwrap();
    for secret in [
        bot_token.as_str(),
        &token_b64,
        &token_embedded,
        &token_urlsafe,
        &token_hex_all,
        vault_secret,
        &vault_pct,
    ] {
        assert!(
            !recorded.contains(secret),
            "secret {secret:?} leaked into Record"
        );
    }
    let finished_actions = events_of_run(&events, EventKind::ActionFinished, run);
    let recorded_output = finished_actions[0].data["output"].as_str().unwrap();
    assert!(recorded_output.contains("[redacted]"), "{recorded_output}");

    // Download the saved Page HTML and confirm zero secret bytes survived.
    let page_html = reqwest::Client::new()
        .get(format!("{}/api/pages/{page_id}/content", running.url()))
        .bearer_auth(&local.token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page_html.contains("[redacted]"), "{page_html}");
    assert!(!page_html.contains(&bot_token), "{page_html}");
    assert!(!page_html.contains(&token_b64), "{page_html}");
    assert!(!page_html.contains(vault_secret), "{page_html}");
    assert!(!page_html.contains(&vault_pct), "{page_html}");

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_provider_http_400_scrubs_api_key_before_record_and_chat() {
    use axum::http::StatusCode;
    use axum::routing::post;

    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let api_key = "sk-space-provider-echo-987654";

    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            (
                StatusCode::BAD_REQUEST,
                format!("{{\"error\":{{\"message\":\"invalid api key {api_key}\"}}}}"),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: base,
            api_key: api_key.to_owned(),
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
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "hello", None).await);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "failed");

    let reply = last_message(&mut socket, chat).await;
    let reply_text = reply["text"].as_str().unwrap();
    assert!(!reply_text.contains(api_key), "{reply_text}");
    assert!(reply_text.contains("[redacted]"), "{reply_text}");

    let events = live_record(&running).await;
    let record = serde_json::to_string(&events).unwrap();
    assert!(!record.contains(api_key), "API key leaked into Record");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_entry_answers_the_card_and_admits_the_bot_to_the_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "deploy-key",
            }),
        ),
        text("used the grant"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let entry = save_secret(
        &mut socket,
        "shared-deploy",
        "Shared deploy key",
        "Use it to deploy",
        "sk-shared-grant-value",
    )
    .await;
    // The entry is the User's but no Bot may use it yet.
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(Vec::new())),
            values: None,
            expected_bots: None,
        }),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "deploy", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);
    let granted = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: None,
            secrets: None,
            values: None,
            grant: Some(neha::surface::VaultGrant {
                entry,
                persistent: false,
            }),
            ephemeral: false,
        }),
    )
    .await;
    assert_eq!(granted["entry"], json!(entry));
    assert_eq!(granted["granted"], json!(true));

    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "used the grant"
    );

    let events = live_record(&running).await;
    assert_eq!(
        events_of_run(&events, EventKind::VaultRequestGranted, run).len(),
        1,
        "the reuse is recorded as a grant, not a save"
    );
    assert!(
        events_of_run(&events, EventKind::VaultSaved, run).is_empty(),
        "a grant saves nothing"
    );
    let answers = events_of_run(&events, EventKind::VaultAnswered, run);
    assert_eq!(answers.len(), 1);
    let answer = answers[0].data["answer"]
        .as_str()
        .expect("the granted answer");
    assert!(
        answer.contains("The Vault entry \"shared-deploy\" is saved and authorized."),
        "{answer}"
    );
    assert!(answer.contains("env: SHARED_DEPLOY"), "{answer}");
    assert!(
        !answer.contains("sk-shared-grant-value"),
        "the answer never carries the value: {answer}"
    );

    // The one-off grant dies with the Run: the entry's sharing is unchanged.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_eq!(listed["entries"][0]["bots"], json!({"chosen": []}));

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// A Bot asks for a name another Bot owns and cannot use: the card names no
/// replacement, so the User may decline, grant, or save a one-off entry beside
/// it, and only an explicit replace changes the held entry.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_without_access_can_decline_and_save_one_off_beside_a_held_name() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let deploy = json!({
        "label": "Deploy key",
        "purpose": "Push the release",
        "kind": "secret",
        "name": "deploy-key",
    });
    let (base, provider_task) = scripted_provider(vec![
        tool("request_credential", deploy.clone()),
        text("I continued without the key."),
        tool("request_credential", deploy.clone()),
        text("I used the one-off key."),
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "deploy-key",
                "replace": true,
            }),
        ),
        text("I replaced the key."),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot_a, _chat_a, _computer_a) = hosted_bot(&mut socket).await;
    let (_bot_b, chat_b, _computer_b) = hosted_bot(&mut socket).await;

    // The owner's entry names only Bot A, so Bot B may not use it.
    let saved = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSet(VaultSet {
            kind: VaultKind::Secret,
            name: "deploy-key".to_owned(),
            label: "Deploy key".to_owned(),
            hint: "Push the release".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Secret),
            schema: None,
            values: None,
            secrets: Some(std::collections::BTreeMap::from([(
                "value".to_owned(),
                "sk-owned-by-a".to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(vec![bot_a])),
        }),
    )
    .await;
    let entry = id_of(&saved["entry"]);

    // The first request names no replacement: the card can be declined, and
    // the Run continues.
    let run = run_of(&submit(&mut socket, chat_b, "deploy without a key", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let card = pending_credential(&mut socket).await;
    assert!(
        card["replace"].is_null(),
        "an entry the Bot cannot use names no replacement: {card}"
    );
    let request = id_of(&card["request"]);
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultDecline { request },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat_b).await["text"],
        "I continued without the key."
    );

    // A persistent save under the held name is refused and leaves the card
    // waiting; the one-off save answers it without touching Bot A's entry.
    let run = run_of(&submit(&mut socket, chat_b, "deploy with a one-off key", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-persistent-b".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Conflict, ref message)) if message.contains("this name")),
        "{refused:?}"
    );
    assert_eq!(
        id_of(&pending_credential(&mut socket).await["request"]),
        request,
        "the refused save leaves the card pending"
    );
    let one_off = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: Some("sk-one-off-b".to_owned().into()),
            secrets: None,
            values: None,
            grant: None,
            ephemeral: true,
        }),
    )
    .await;
    let one_off_entry = id_of(&one_off["entry"]);
    assert_eq!(one_off["ephemeral"], json!(true));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat_b).await["text"],
        "I used the one-off key."
    );

    // The one-off entry died with its Run, and the held entry kept its value.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(
        entries.len(),
        1,
        "the one-off entry does not join the Vault: {listed}"
    );
    assert_eq!(entries[0]["entry"], json!(entry));
    assert_eq!(entries[0]["name"], "deploy-key");
    assert!(
        entries
            .iter()
            .all(|shown| shown["entry"] != json!(one_off_entry)),
        "the one-off entry is gone"
    );
    assert_eq!(
        projected_vault_value(&running, entry).await.as_deref(),
        Some("{\"value\":\"sk-owned-by-a\"}"),
        "the one-off save never overwrote the held entry"
    );

    // Sharing the entry with Bot B authorizes an explicit replacement, which
    // upgrades the held entry in place.
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::All),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let run = run_of(&submit(&mut socket, chat_b, "replace the key", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let card = pending_credential(&mut socket).await;
    assert_eq!(
        card["replace"],
        json!(entry),
        "an authorized replace names the entry: {card}"
    );
    let request = id_of(&card["request"]);
    let replaced = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-replaced-by-b".to_owned().into(),
        },
    )
    .await;
    assert_eq!(replaced["entry"], json!(entry));
    assert_eq!(replaced["granted"], json!(false));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat_b).await["text"],
        "I replaced the key."
    );
    assert_eq!(
        projected_vault_value(&running, entry).await.as_deref(),
        Some("{\"value\":\"sk-replaced-by-b\"}"),
        "the replacement rotates the entry's one value"
    );

    // No Vault event carries a value, whichever path saved one.
    let events = live_record(&running).await;
    let shown: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    for value in ["sk-owned-by-a", "sk-one-off-b", "sk-replaced-by-b"] {
        assert_no_plaintext("the record", value, &shown);
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// A structured replacement patch must name the entry's own secret fields: a
/// patch that names nothing, an unknown field, or a public one changes no
/// secret and must not rotate the sealed generation.
#[tokio::test(flavor = "multi_thread")]
async fn a_structured_replacement_refuses_a_patch_that_names_no_secret_field() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let saved = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSet(VaultSet {
            kind: VaultKind::Secret,
            name: "prod-bastion".to_owned(),
            label: "Bastion".to_owned(),
            hint: "Reach the bastion.".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Ssh),
            schema: None,
            values: Some(std::collections::BTreeMap::from([
                ("host".to_owned(), json!("10.0.1.5")),
                ("username".to_owned(), json!("ubuntu")),
            ])),
            secrets: Some(std::collections::BTreeMap::from([
                (
                    "private_key".to_owned(),
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----\n"
                        .to_owned()
                        .into(),
                ),
                ("passphrase".to_owned(), "key-pass".to_owned().into()),
            ])),
            bots: None,
        }),
    )
    .await;
    let entry = id_of(&saved["entry"]);
    let sealed = projected_generation(&running, entry).expect("the saved generation");
    let before = projected_vault_value(&running, entry)
        .await
        .expect("the saved value");

    for patch in [
        std::collections::BTreeMap::new(),
        std::collections::BTreeMap::from([("bogus".to_owned(), "".to_owned().into())]),
        std::collections::BTreeMap::from([("host".to_owned(), "10.0.1.6".to_owned().into())]),
    ] {
        let refused = try_command(
            &mut socket,
            Id::new(),
            CommandCall::VaultReplace {
                entry,
                value: None,
                secrets: Some(patch),
            },
        )
        .await;
        let (code, _message) = refused.expect_err("a patch that names no secret field");
        assert_eq!(code, ErrorCode::InvalidArgument);
    }
    assert_eq!(
        projected_generation(&running, entry),
        Some(sealed),
        "a refused patch rotates no generation"
    );
    assert_eq!(
        projected_vault_value(&running, entry).await,
        Some(before),
        "a refused patch changes no value"
    );

    // An empty string clears an optional secret; the required fields and the
    // fields the patch does not name stay.
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultReplace {
            entry,
            value: None,
            secrets: Some(std::collections::BTreeMap::from([(
                "passphrase".to_owned(),
                "".to_owned().into(),
            )])),
        },
    )
    .await;
    let after = projected_vault_value(&running, entry)
        .await
        .expect("the replacement");
    let decoded: std::collections::BTreeMap<String, String> = serde_json::from_str(&after).unwrap();
    assert!(!decoded.contains_key("passphrase"));
    assert!(decoded.contains_key("private_key"));
    assert_ne!(
        projected_generation(&running, entry),
        Some(sealed),
        "a real change rotates the generation"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Vault at its entry limit still shows the User a choice: the card is
/// created, a reuse grant and a one-off save answer it, and only a persistent
/// save crossing the limit is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_vault_still_creates_the_card_and_answers_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let users = command(&mut socket, Id::new(), CommandCall::UserList).await;
    let acting: Id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["role"] == json!("owner"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // The owner's Vault holds the most entries, recorded the way the command
    // records them.
    let entries: Vec<Id> = (0..neha::vault::MAX_ENTRIES).map(|_| Id::new()).collect();
    let drafts: Vec<EventDraft> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            EventDraft::new(
                EventKind::VaultSaved,
                Author::User(acting),
                json!({
                    "entry": entry,
                    "owner": acting,
                    "kind": "secret",
                    "name": format!("seed-{index}"),
                    "label": "Seeded entry",
                    "hint": "A seeded entry",
                    "bots": "all",
                    "request": null,
                    "replaced": null,
                }),
            )
            .acting(acting)
        })
        .collect();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed-vault-limit", drafts))
        .await
        .unwrap();

    let ask = json!({
        "label": "Fresh key",
        "purpose": "Use a new key",
        "kind": "secret",
        "name": "fresh-key",
    });
    let (base, provider_task) = scripted_provider(vec![
        tool("request_credential", ask.clone()),
        text("used the grant"),
        tool("request_credential", ask.clone()),
        text("used the one-off"),
        tool("request_credential", ask.clone()),
        text("declined"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    // The full Vault is no refusal: the card is created and the User chooses to
    // reuse an entry they already hold.
    let run = run_of(&submit(&mut socket, chat, "use a credential", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let card = pending_credential(&mut socket).await;
    let request = id_of(&card["request"]);
    assert_eq!(card["name"], "fresh-key");
    let granted = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: None,
            secrets: None,
            values: None,
            grant: Some(neha::surface::VaultGrant {
                entry: entries[0],
                persistent: false,
            }),
            ephemeral: false,
        }),
    )
    .await;
    assert_eq!(granted["granted"], json!(true));
    assert_eq!(granted["entry"], json!(entries[0]));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "used the grant"
    );

    // A one-off save answers the next card without crossing the limit.
    let run = run_of(&submit(&mut socket, chat, "save a one-off", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);
    let one_off = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: Some("sk-one-off-value".to_owned().into()),
            secrets: None,
            values: None,
            grant: None,
            ephemeral: true,
        }),
    )
    .await;
    assert_eq!(one_off["ephemeral"], json!(true));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "used the one-off"
    );

    // Saving a new entry for good still crosses the limit: the answer is
    // refused and the card stays for another choice.
    let run = run_of(&submit(&mut socket, chat, "save one for good", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-persistent-value".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Conflict, ref message)) if message.contains("most entries")),
        "{refused:?}"
    );
    assert_eq!(
        id_of(&pending_credential(&mut socket).await["request"]),
        request,
        "the refused save leaves the card pending"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultDecline { request },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(last_message(&mut socket, chat).await["text"], "declined");

    // The one-off entry died with its run, and no persistent entry was added.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    let listed_entries = listed["entries"].as_array().unwrap();
    assert_eq!(listed_entries.len(), neha::vault::MAX_ENTRIES);
    assert!(
        listed_entries
            .iter()
            .all(|entry| entry["name"] != json!("fresh-key")),
        "the persistent save saved nothing"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// A session pins the Vault values it started with. Deleting the entry while
/// the session lives must not stop its later output from being scrubbed: the
/// process still holds the old value and can print it.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_keeps_scrubbing_a_deleted_vault_value() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded, gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "printf '%s' \"$SITE_API_KEY\"", "wait_ms": 0}),
            ),
            // The next Model request waits, so the entry can be deleted before
            // the read that prints the old value is even planned.
            hold_tool(
                "process_read",
                json!({"session_id": "process-1", "stdout_cursor": 0, "wait_ms": 0}),
            ),
            text("done"),
        ],
    )
    .await;
    let value = "sk-live/abc+def-123";
    let entry = save_secret(
        &mut local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        value,
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "print the key", None).await);
    let approval = id_of(&approval_for_run(&mut local.socket, run).await["approval"]);
    decide_approval(&mut local.socket, approval, true, false).await;

    // The start answers no output; the session is now registered with the
    // value it was given.
    let start_id = match next_host_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, .. } => id,
        other => panic!("expected a process start, got {other:?}"),
    };
    let started = json!({
        "session": "process-1",
        "stdout": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0, "at_end": false},
        "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0, "at_end": false},
        "exited": false,
        "exit_code": null,
        "signal": null,
        "pty": false,
        "written": 0,
        "note": null
    });
    send_device(
        &mut local.device,
        DeviceFrame::Result {
            id: start_id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(&started).unwrap()),
            picture: None,
        },
    )
    .await;

    // Wait until the Model's next request is recorded and held, then delete the
    // entry: the read is planned after this point and its selection no longer
    // names the value, but the running command still holds it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while recorded.lock().unwrap().len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the Model asked for the next step"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::VaultRemove { entry },
    )
    .await;
    gates[0].open();

    let read_id = match next_host_frame(&mut local.device).await {
        HostFrame::ProcessRead { id, session, .. } => {
            assert_eq!(session, "process-1");
            id
        }
        other => panic!("expected a process read, got {other:?}"),
    };
    let read = json!({
        "session": "process-1",
        "stdout": {
            "cursor": 0,
            "next_cursor": value.len(),
            "text": value,
            "lost_bytes": 0,
            "at_end": true
        },
        "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0, "at_end": true},
        "exited": true,
        "exit_code": 0,
        "signal": null,
        "pty": false,
        "written": 0,
        "note": null
    });
    send_device(
        &mut local.device,
        DeviceFrame::Result {
            id: read_id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(&read).unwrap()),
            picture: None,
        },
    )
    .await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");

    let requests = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    assert!(
        !requests.contains(value),
        "the session's later output still loses the deleted value"
    );
    assert!(
        requests.contains("[redacted]"),
        "the Model reads the scrubbed output instead"
    );
    let actions = shown["actions"].as_array().expect("the Run lists actions");
    for row in actions {
        assert!(
            !serde_json::to_string(row).unwrap().contains(value),
            "no Record row carries the value: {row}"
        );
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}
