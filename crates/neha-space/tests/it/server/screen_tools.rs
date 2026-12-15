//! Worker screen tools, first-use consent, and pictures.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_bot_with_a_reading_model_is_offered_the_screen_tools() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![text("done")]).await;
    let (_bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "look around", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let request = recorded
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("the Model was called");
    let names = tool_names(&request);
    for tool in neha_loop::tools::SCREEN_NAMES {
        assert!(
            names.iter().any(|name| name == tool),
            "{tool} is offered to a reading Model on a worker: {names:?}"
        );
    }
    assert!(names.iter().any(|name| name == "shell"), "{names:?}");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// Hosted Compute that starts draining between two steps of one `screen_act`
// batch stops the rest of the batch: the remaining command and the trailing
// picture never reach the Worker, and the tool returns the drain refusal so the
// Model can finish the Run with text.
#[tokio::test(flavor = "multi_thread")]
async fn a_drain_between_batch_steps_stops_the_rest_of_the_batch() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (_bot, chat, computer, mut device, provider_task) = worker_screen_bot(
        &mut socket,
        &running,
        &tokens,
        vec![
            tool(
                "screen_act",
                json!({
                    "actions": [
                        {"kind": "wait", "ms": 1},
                        {"kind": "wait", "ms": 1},
                    ],
                    "observe": true,
                }),
            ),
            text("done"),
        ],
    )
    .await;

    let worker = neha_space::test_support::server::worker_runtime(
        &neha_space::test_support::server::server_for_test(&running),
    )
    .expect("the fixture runs Workers");
    // Hold the Computer's lifecycle lock so the drain manager cannot end the
    // Run between two steps of the batch: the batch's own dispatch checks are
    // what this test observes.
    let lifecycle = worker.lock_lifecycle_for_test(computer).await;
    let run = run_of(&submit(&mut socket, chat, "wait twice", None).await);
    // The batch's first command is in flight when Hosted Compute starts to
    // drain the Computer; its result still arrives.
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action { id, action, .. } => break (id, action),
            _ => continue,
        }
    };
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    let reason = "the Deployment Hosted Compute credit is exhausted";
    worker.mark_draining(computer, reason);
    reply_action(&mut device, id, ActionStatus::Succeeded, "waited").await;

    // Neither the batch's second command nor its trailing screenshot may be
    // dispatched once the Computer drains.
    let next = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let HostFrame::Action { .. } = next_host_frame(&mut device).await {
                return;
            }
        }
    })
    .await;
    assert!(
        next.is_err(),
        "a drained batch dispatches no remaining step and takes no trailing picture"
    );
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(
        finished["status"], "succeeded",
        "the tool refusal leaves the Run to answer with text: {finished}"
    );
    let action = &finished["actions"][0];
    assert_eq!(action["status"], "failed", "{finished}");
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error.contains(reason)),
        "the failed tool names the drain: {finished}"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a drained batch writes no approval card"
    );

    drop(lifecycle);
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_bot_with_a_model_that_cannot_read_images_is_not_offered_the_screen_tools() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![text("done")]).await;
    let (_bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, false).await;

    let run = run_of(&submit(&mut socket, chat, "look around", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let request = recorded
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("the Model was called");
    let names = tool_names(&request);
    for tool in neha_loop::tools::SCREEN_NAMES {
        assert!(
            !names.iter().any(|name| name == tool),
            "{tool} needs a Model that reads images: {names:?}"
        );
    }
    assert!(names.iter().any(|name| name == "shell"), "{names:?}");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_process_local_hosted_computer_is_not_offered_the_screen_tools() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![text("done")]).await;
    let (_bot, chat, _computer) = reading_tool_bot(&mut socket, base).await;

    let run = run_of(&submit(&mut socket, chat, "look around", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let request = recorded
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("the Model was called");
    let names = tool_names(&request);
    for tool in neha_loop::tools::SCREEN_NAMES {
        assert!(
            !names.iter().any(|name| name == tool),
            "a process-local Hosted Computer has no desktop: {names:?}"
        );
    }
    assert!(names.iter().any(|name| name == "shell"), "{names:?}");

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_screen_action_runs_without_a_first_use_card() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("screenshot", json!({})), text("done")]).await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    // The isolated Hosted sandbox runs the screenshot without a consent card.
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a Hosted screen action never asks its first use"
    );
    let actions = started_actions(&running, run).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["tool"], json!("screenshot"));

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_ask_rule_still_asks_for_a_screen_tool() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("screenshot", json!({})), text("done")]).await;
    let (bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    // A User's Ask rule tightens the Hosted sandbox for that screen tool.
    command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "screenshot", None, None),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "rule", "{approval}");
    assert_eq!(approval["tool"], "screenshot");
    assert!(
        started_actions(&running, run).await.is_empty(),
        "no screen action reaches the Computer before the answer"
    );

    // A denial rejects this one action; the Run continues without it.
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "done",
        "the Model sees the denial and continues"
    );
    assert!(
        started_actions(&running, run).await.is_empty(),
        "a denied screen action never runs"
    );
    assert_eq!(
        requested_approvals(&running, run).await.len(),
        1,
        "the explicit Ask rule asks once for the denied call"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_screenshot_reaches_the_record_as_a_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![tool("screenshot", json!({})), hold("done")]).await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    let action = answer_screen_picture(&mut device).await;
    assert!(matches!(action, WireAction::Screen { .. }));

    wait_for_requests(&recorded, 2).await;
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::ActionFinished && event.data["run"] == json!(run))
        .expect("the screenshot finished");
    let digest = finished.data["image"]
        .as_str()
        .expect("the finished screenshot names its picture");
    let sent = worker_picture();
    let picture = URL_SAFE_NO_PAD.decode(&sent.bytes).unwrap();
    assert_eq!(
        running.test_fields().blobs.get(digest).await.unwrap(),
        picture,
        "the record names the picture the worker sent"
    );

    let token = sign_in(&running, "Ada").await;
    let action: Id = serde_json::from_value(finished.data["action"].clone()).unwrap();
    let url = format!("{}/api/runs/{run}/actions/{action}/image", running.url());
    let client = reqwest::Client::new();
    let active = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(active.status(), reqwest::StatusCode::OK);
    assert_eq!(active.bytes().await.unwrap().as_ref(), picture.as_slice());

    // Finish between the active SQL snapshot and the Hot read; the terminal
    // Hot row still carries the picture the old active-only branch skipped.
    let (reached, release) =
        neha_space::test_support::server::pause_action_image_after_snapshot_for_test(run, action);
    let image_url = url.clone();
    let image_token = token.clone();
    let reading = tokio::spawn(async move {
        reqwest::Client::new()
            .get(image_url)
            .bearer_auth(image_token)
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the image read pauses after its active SQL snapshot");
    gates[0].open();
    let finished = tokio::time::timeout(Duration::from_secs(10), wait_run(&mut socket, run))
        .await
        .expect("the Run finishes while its picture is read");
    assert_eq!(finished["status"], "succeeded");
    release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .expect("the image read resumes")
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap().as_ref(), picture.as_slice());

    let response = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.headers()[reqwest::header::CONTENT_TYPE],
        "image/jpeg"
    );
    assert_eq!(
        response.headers()[reqwest::header::CONTENT_LENGTH],
        picture.len().to_string()
    );
    let etag = response.headers()[reqwest::header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(etag, format!("\"{digest}\""));
    assert_eq!(response.bytes().await.unwrap().as_ref(), picture.as_slice());
    let cached = client
        .get(&url)
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, format!("W/{etag}"))
        .send()
        .await
        .unwrap();
    assert_eq!(cached.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached.bytes().await.unwrap().is_empty());

    // The Model that reads images gets the picture the action made with its
    // result on the request after it.
    let requests = recorded.lock().unwrap().clone();
    let after = requests.last().expect("the Model was called again");
    assert!(
        serde_json::to_string(after).unwrap().contains("image_url"),
        "a decodable picture reaches a reading Model: {after}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_only_model_never_reads_a_replayed_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("screenshot", json!({})),
        tool(
            "run_skill_script",
            json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
        ),
        text("done"),
    ])
    .await;
    // One Provider with a reading Model and a text-only one; the Bot starts on
    // the reading one and changes while its run waits.
    let connected = command(&mut socket, Id::new(), provider_add_reading_and_text(base)).await;
    let model = |name: &str| {
        serde_json::from_value::<Id>(
            connected["models"]
                .as_array()
                .expect("the Provider's Models")
                .iter()
                .find(|model| model["name"] == json!(name))
                .unwrap_or_else(|| panic!("the {name} Model"))["id"]
                .clone(),
        )
        .unwrap()
    };
    let text_only = model("text-only");
    let (bot, chat, computer) = hosted_bot(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    // An explicit Ask rule makes the script's first run wait, so the second
    // step waits after the screenshot ran and the Model can change before the
    // resume.
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun the script.",
            &[("hello.sh", "printf hello")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;

    seed_script_rule(&running, bot, skill, "hello.sh").await;
    let run = run_of(&submit(&mut socket, chat, "look around", None).await);
    // The sandbox takes the screenshot, then asks the Model for the script's
    // first run and waits on the Ask rule's card.
    answer_screen_picture(&mut device).await;
    let script = approval_for_run(&mut socket, run).await;
    assert_eq!(script["reason"], "rule", "{script}");
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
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
            model: Some(text_only),
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let approval_id: Id = serde_json::from_value(script["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    answer_next_action(&mut device, "hello").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        3,
        "the Model is called once per step: {requests:?}"
    );
    // The third request is the one the resumed run sends after its Model
    // changed: the recorded screenshot replays as text plus the non-vision
    // note, never as pixels.
    let resumed = &requests[2];
    let messages = resumed["messages"]
        .as_array()
        .expect("the request carries its Messages");
    assert!(
        messages.iter().any(|message| message["role"] == "tool"
            && message["content"].as_str() == Some(
                "screenshot 2x2 (a JPEG)\n[this Model does not read images; use shell tools to inspect it]"
            )),
        "the recorded screenshot's text reaches the text-only Model: {resumed}"
    );
    assert!(
        !serde_json::to_string(resumed)
            .unwrap()
            .contains("image_url"),
        "a Model that cannot read images receives no pixels: {resumed}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_act_batch_runs_in_order_and_returns_a_trailing_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "screen_act",
            json!({"actions": [
                {"kind": "left_click", "x": 10, "y": 20},
                {"kind": "type", "text": "hello"},
                {"kind": "key", "keys": "Return"},
                {"kind": "cursor_position"},
            ]}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "do it", None).await);
    let click = answer_screen_text(&mut device, "clicked").await;
    match click {
        WireAction::Screen {
            command:
                neha_computer::screen_driver::ScreenCommand::Pointer {
                    pointer:
                        neha_computer::screen_driver::Pointer::Click {
                            x: 10,
                            y: 20,
                            button: 1,
                            count: 1,
                        },
                },
        } => {}
        other => panic!("the batch clicks first: {other:?}"),
    }
    let typed = answer_screen_text(&mut device, "typed").await;
    assert!(
        matches!(
            typed,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Type { ref text },
            } if text == "hello"
        ),
        "the batch types next: {typed:?}"
    );
    let key = answer_screen_text(&mut device, "pressed").await;
    assert!(
        matches!(
            key,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Key { ref keys },
            } if keys == "Return"
        ),
        "the batch presses the key third: {key:?}"
    );
    let cursor = answer_screen_text(&mut device, "120, 40").await;
    assert!(
        matches!(
            cursor,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::CursorPosition,
            }
        ),
        "the batch reads the pointer last: {cursor:?}"
    );
    // The trailing look is the batch's own screenshot, after every action.
    let shot = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            shot,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the batch takes its trailing picture last: {shot:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    // One Action carries the whole batch, and its record holds the picture.
    let started = started_actions(&running, run).await;
    assert_eq!(
        started.len(),
        1,
        "one started Action per batch: {started:?}"
    );
    assert_eq!(started[0].data["tool"], json!("screen_act"));
    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let finished = finished
        .iter()
        .find(|event| event.data["tool"] == json!("screen_act"))
        .expect("the batch's result is recorded");
    assert_eq!(finished.data["status"], "succeeded", "{finished:?}");
    assert!(
        finished.data["image"].is_string(),
        "the trailing picture is recorded with the batch: {finished:?}"
    );
    assert!(
        finished.data["output"]
            .as_str()
            .is_some_and(|text| text.contains("cursor_position: 120, 40")),
        "a read-only command's answer reaches the Model: {finished:?}"
    );

    // The reading Model receives that picture with the batch's result.
    let requests = recorded.lock().unwrap().clone();
    let after = requests.last().expect("the Model was called again");
    assert!(
        serde_json::to_string(after).unwrap().contains("image_url"),
        "the trailing picture reaches a reading Model: {after}"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_screen_act_stops_without_a_trailing_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "screen_act",
            json!({"actions": [
                {"kind": "left_click", "x": 10, "y": 20},
                {"kind": "type", "text": "hello"},
            ]}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "do it", None).await);
    let click = answer_screen_text(&mut device, "clicked").await;
    assert!(
        matches!(click, WireAction::Screen { .. }),
        "the batch clicks first: {click:?}"
    );
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the batch's typing, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Type { .. },
            }
        ),
        "the batch types second: {action:?}"
    );
    // The second action fails; the batch stops there and takes no picture.
    reply_action(&mut device, id, ActionStatus::Failed, "the field is gone").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let finished = finished
        .iter()
        .find(|event| event.data["tool"] == json!("screen_act"))
        .expect("the batch's result is recorded");
    assert_eq!(finished.data["status"], "failed", "{finished:?}");
    assert_eq!(
        finished.data["image"],
        json!(null),
        "a stopped batch returns no trailing picture: {finished:?}"
    );
    assert!(
        finished.data["output"].as_str().is_some_and(|text| text
            .contains("Completed 1/2 actions; action 2 (type) failed: the field is gone")),
        "the result names where the batch stopped: {finished:?}"
    );

    // The Model reads the progress and the reason, and gets no pixels.
    let requests = recorded.lock().unwrap().clone();
    let after = requests.last().expect("the Model was called again");
    assert!(
        serde_json::to_string(after)
            .unwrap()
            .contains("Completed 1/2 actions"),
        "the failure reaches the Model: {after}"
    );
    assert!(
        !serde_json::to_string(after).unwrap().contains("image_url"),
        "a stopped batch sends no picture: {after}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_act_batch_takes_no_trailing_screenshot_after_a_takeover() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "screen_act",
            json!({"actions": [{"kind": "left_click", "x": 10, "y": 20}]}),
        ),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let mut viewer = open_viewer(&running, bot, &owner).await;

    let run = run_of(&submit(&mut socket, chat, "click and type", None).await);
    // The single command is in flight when the User claims the screen: the
    // Space answers it, then refuses the trailing screenshot.
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action { id, action, .. } => break (id, action),
            _ => continue,
        }
    };
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    claim(&mut viewer).await;
    expect_control_state(&mut viewer, true).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control to begin, got {other:?}"),
    }
    reply_action(&mut device, id, ActionStatus::Succeeded, "done").await;

    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["waiting"]["reason"], "control",
        "the batch stands aside for the User: {shown}"
    );
    let actions = started_actions(&running, run).await;
    assert_eq!(actions.len(), 1, "the batch is one Action: {actions:?}");
    assert_eq!(actions[0].data["tool"], json!("screen_act"));
    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let finished = finished
        .iter()
        .find(|event| event.data["tool"] == json!("screen_act"))
        .expect("the batch's result is recorded");
    assert_eq!(
        finished.data["image"],
        json!(null),
        "a stopped batch returns no trailing picture: {finished:?}"
    );
    // Nothing reaches the Computer for the trailing capture either: the batch
    // returns before it asks.
    let screenshot = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let HostFrame::Action { .. } = next_host_frame(&mut device).await {
                return;
            }
        }
    })
    .await;
    assert!(
        screenshot.is_err(),
        "a stopped batch asks the Computer for no trailing picture"
    );

    // The User releases the screen: the same run resumes, observes afresh,
    // and finishes.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    let resumed = answer_screen_picture(&mut device).await;
    assert!(
        matches!(resumed, WireAction::Screen { .. }),
        "the resumed run takes the observation it owes"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}
