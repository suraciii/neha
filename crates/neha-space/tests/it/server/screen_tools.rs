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
async fn the_first_screen_action_asks_before_it_runs() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("screenshot", json!({})), text("done")]).await;
    let (_bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_screen_use");
    assert_eq!(approval["tool"], "screenshot");
    assert_eq!(
        approval["lasting_scope"],
        serde_json::json!({ "screen": {} }),
        "the card says what Always allow would cover: {approval}"
    );
    assert!(
        started_actions(&running, run).await.is_empty(),
        "no screen action reaches the Computer before the answer"
    );

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "failed");
    assert!(
        started_actions(&running, run).await.is_empty(),
        "a denied screen action never runs"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_covers_every_later_screen_action_of_the_run() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        tool("left_click", json!({"x": 10, "y": 20})),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;

    // The resumed run executes the recorded screenshot, then the click.
    let screenshot = answer_screen_text(&mut device, "screenshot 1280x800 (4 bytes)").await;
    assert!(
        matches!(screenshot, WireAction::Screen { .. }),
        "the Computer receives the screenshot the Model asked for"
    );
    answer_screen_text(&mut device, "done").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let actions = started_actions(&running, run).await;
    let tools: Vec<&str> = actions
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(tools, ["screenshot", "left_click"], "{tools:?}");
    assert_eq!(
        requested_approvals(&running, run).await.len(),
        1,
        "the allow covers the run's later screen actions"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_consent_covers_only_the_run_it_was_given_in() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        text("first"),
        tool("screenshot", json!({})),
        text("second"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let first = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    let approval = approval_for_run(&mut socket, first).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert_eq!(requested_approvals(&running, first).await.len(), 1);

    // The next run is another consent question: the run's allow does not
    // outlive its run.
    let second = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, second, "waiting").await;
    let approval = approval_for_run(&mut socket, second).await;
    assert_eq!(approval["reason"], "first_screen_use");
    assert_eq!(approval["tool"], "screenshot");
    assert!(
        started_actions(&running, second).await.is_empty(),
        "the second run's screen action waits for its own answer"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "failed");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lasting_answer_covers_the_screen_tools_for_later_runs() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        text("first"),
        tool("left_click", json!({"x": 1, "y": 2})),
        text("second"),
        tool("screenshot", json!({})),
        text("third"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let first = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    let approval = approval_for_run(&mut socket, first).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");

    let rules = approvals_of(&mut socket, bot).await;
    let screen_rules: Vec<&Value> = rules
        .iter()
        .filter(|rule| {
            rule["tool"]
                .as_str()
                .is_some_and(neha_loop::tools::is_screen)
        })
        .collect();
    assert_eq!(
        screen_rules.len(),
        neha_loop::tools::SCREEN_NAMES.len(),
        "a lasting answer covers every screen tool: {rules:?}"
    );
    for rule in &screen_rules {
        assert_eq!(rule["effect"], "allow", "{rule}");
        assert_eq!(
            rule["screen"], true,
            "a screen rule is told apart from a rule that merely shares a tool name: {rule}"
        );
    }

    let second = run_of(&submit(&mut socket, chat, "click it", None).await);
    let click = answer_screen_text(&mut device, "done").await;
    assert!(
        matches!(click, WireAction::Screen { .. }),
        "the lasting allow runs the next run's screen action without a card"
    );
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "a lasting allow asks nothing in a later run"
    );
    assert_eq!(
        started_actions(&running, second).await.len(),
        1,
        "one screen action ran"
    );

    // Removing the lasting rules makes the next run ask again.
    for rule in &screen_rules {
        let rule: Id = serde_json::from_value(rule["rule"].clone()).unwrap();
        command(&mut socket, Id::new(), CommandCall::RuleRemove { rule }).await;
    }
    let third = run_of(&submit(&mut socket, chat, "look once more", None).await);
    wait_status(&mut socket, third, "waiting").await;
    let approval = approval_for_run(&mut socket, third).await;
    assert_eq!(
        approval["reason"], "first_screen_use",
        "with no lasting rule the run asks again: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, third).await["status"], "failed");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_first_screen_consents_share_one_rule_per_screen_tool() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        text("first"),
        tool("screenshot", json!({})),
        text("second"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The first use asks once for the run, and its Always allow covers the
    // whole screen family.
    let first = run_of(&submit(&mut socket, chat, "look once", None).await);
    let first_card = approval_for_run(&mut socket, first).await;
    assert_eq!(first_card["reason"], "first_screen_use");
    let first_id: Id = serde_json::from_value(first_card["approval"].clone()).unwrap();
    decide_approval(&mut socket, first_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    let rules = approvals_of(&mut socket, bot).await;
    let screen_rules: Vec<Value> = rules
        .iter()
        .filter(|rule| {
            rule["tool"]
                .as_str()
                .is_some_and(neha_loop::tools::is_screen)
        })
        .cloned()
        .collect();
    assert_eq!(
        screen_rules.len(),
        neha_loop::tools::SCREEN_NAMES.len(),
        "one consent covers one rule per screen tool: {rules:?}"
    );
    let left_click = screen_rules
        .iter()
        .find(|rule| rule["tool"] == json!("left_click"))
        .expect("the left_click rule")
        .clone();
    let left_click_rule: Id = serde_json::from_value(left_click["rule"].clone()).unwrap();

    // Removing one tool's rule makes that tool's next use ask again; the
    // second Always allow reuses the rule the first answer wrote for every
    // other tool rather than duplicating it.
    let screenshot: Id = serde_json::from_value(
        screen_rules
            .iter()
            .find(|rule| rule["tool"] == json!("screenshot"))
            .expect("the screenshot rule")["rule"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleRemove { rule: screenshot },
    )
    .await;
    let second = run_of(&submit(&mut socket, chat, "look again", None).await);
    let second_card = approval_for_run(&mut socket, second).await;
    assert_eq!(
        second_card["reason"], "first_screen_use",
        "the tool whose rule was removed asks again: {second_card}"
    );
    let second_id: Id = serde_json::from_value(second_card["approval"].clone()).unwrap();
    let second_decision = decide_approval(&mut socket, second_id, true, true).await;
    let named = second_decision["rules"]
        .as_array()
        .expect("the answer names the rules it keeps");
    assert_eq!(
        named.len(),
        neha_loop::tools::SCREEN_NAMES.len(),
        "the second answer names the whole family: {second_decision}"
    );
    assert!(
        named.iter().any(|rule| rule == &json!(left_click_rule)),
        "the second answer reuses the first answer's rule: {second_decision}"
    );
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");

    // The record still holds one consent per screen tool, the reused rule
    // included.
    let rules = approvals_of(&mut socket, bot).await;
    let screen_rules: Vec<&Value> = rules
        .iter()
        .filter(|rule| {
            rule["tool"]
                .as_str()
                .is_some_and(neha_loop::tools::is_screen)
        })
        .collect();
    assert_eq!(
        screen_rules.len(),
        neha_loop::tools::SCREEN_NAMES.len(),
        "two answers leave one consent per screen tool: {rules:?}"
    );
    let screenshot_rules = screen_rules
        .iter()
        .filter(|rule| rule["tool"] == json!("screenshot"))
        .count();
    assert_eq!(
        screenshot_rules, 1,
        "the removed rule came back once: {rules:?}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_screen_allow_does_not_cover_a_screen_action() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "true"})),
        text("first"),
        tool("screenshot", json!({})),
        text("second"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    // A Hosted Computer refuses a rule command about a Computer action; the
    // record can still hold one from a Bot that used to live on a Local
    // Computer. It allows the shell and is no screen consent.
    seed_rule(&running, bot, "shell").await;

    // A shell rule allows the shell: it is no screen consent.
    let first = run_of(&submit(&mut socket, chat, "run true", None).await);
    answer_next_action(&mut device, "done").await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, first).await.is_empty(),
        "the shell rule covers the shell action"
    );

    let second = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    wait_status(&mut socket, second, "waiting").await;
    let approval = approval_for_run(&mut socket, second).await;
    assert_eq!(
        approval["reason"], "first_screen_use",
        "an ordinary Allow is no screen consent: {approval}"
    );
    assert!(
        started_actions(&running, second).await.is_empty(),
        "the screen action waits even with a same-tool rule absent"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "failed");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_same_named_rule_from_another_surface_is_no_screen_consent() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("screenshot", json!({})), text("done")]).await;
    let (bot, chat, _device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    // A record can hold an Allow rule for a server's tool named `screenshot`.
    // It shares the name but is no screen consent and covers no screen action.
    seed_rule(&running, bot, "screenshot").await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_screen_use",
        "a same-named rule neither answers nor suppresses the first card: {approval}"
    );
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the rule does not allow the action"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "failed");

    finish_worker(
        &mut socket,
        _device,
        provider_task,
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_screenshot_reaches_the_record_as_a_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![tool("screenshot", json!({})), hold("done")]).await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "look at the screen", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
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
    // The script's first run asks, so the second step waits after the
    // screenshot ran and the Model can change before the resume.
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

    let run = run_of(&submit(&mut socket, chat, "look around", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_screen_use", "{approval}");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    // The resumed run takes the screenshot, then asks the Model for the
    // script's first run and waits on that card.
    answer_screen_picture(&mut device).await;
    let script = approval_for_run(&mut socket, run).await;
    assert_eq!(script["reason"], "first_script_run", "{script}");
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: Some(text_only),
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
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
