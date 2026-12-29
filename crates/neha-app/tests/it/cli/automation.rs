//! Automation CLI output and command assembly through the built CLI.

use super::*;

use neha::id::Id;

/// An Automation view the fake Space answers with.
fn automation_view(
    work: Id,
    bot: Id,
    conversation: Id,
    owner: Id,
    name: &str,
    paused: bool,
    next_due: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "work": work,
        "bot": bot,
        "conversation": conversation,
        "creator": owner,
        "name": name,
        "trigger": {"kind": "schedule", "every_seconds": 300},
        "prompt": "Report the automation result.",
        "time_zone": "UTC",
        "paused": paused,
        "done": false,
        "next_due": next_due,
        "failures": 0,
        "seq": "1",
        "can_manage": true,
    })
}

/// One Firing row the fake Space answers with.
fn firing(
    scheduled: &str,
    fired: &str,
    outcome: serde_json::Value,
    run_status: Option<&str>,
    run_error: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "scheduled_at": scheduled,
        "fired_at": fired,
        "outcome": outcome,
        "run_status": run_status,
        "run_error": run_error,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_commands_print_their_details_and_send_the_named_change() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let bot = Id::new();
    let conversation = Id::new();
    let work = Id::new();
    let checked_run = Id::new();
    let started_run = Id::new();
    let check = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([{
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": conversation,
        }])),
        CommandCall::AutomationList { .. } => Ok(json!([automation_view(
            work,
            bot,
            conversation,
            owner,
            "daily report",
            false,
            Some("2026-12-15T02:05:00Z"),
        ),])),
        CommandCall::AutomationHistory { work: asked, limit } if asked == work => {
            assert_eq!(limit, Some(20), "show reads the recent twenty Firings");
            Ok(json!([
                firing(
                    "2026-12-14T07:00:00Z",
                    "2026-12-14T07:00:01Z",
                    json!({"kind": "started", "run": started_run, "check": check}),
                    Some("failed"),
                    Some("the fake Provider failed"),
                ),
                firing(
                    "2026-12-14T06:55:00Z",
                    "2026-12-14T06:55:01Z",
                    json!({"kind": "checked", "run": checked_run}),
                    Some("succeeded"),
                    None,
                ),
                firing(
                    "2026-12-14T06:50:00Z",
                    "2026-12-14T06:50:01Z",
                    json!({"kind": "skipped", "reason": "paused"}),
                    None,
                    None,
                ),
            ]))
        }
        CommandCall::AutomationUpdate(update) if update.work == work => {
            assert!(
                update.name.is_none() && update.trigger.is_none() && update.prompt.is_none(),
                "a pause or resume changes only the paused state: {update:?}"
            );
            let paused = update.paused.expect("a pause or resume names the state");
            Ok(json!({
                "user": owner,
                "work": automation_view(
                    work,
                    bot,
                    conversation,
                    owner,
                    "daily report",
                    paused,
                    if paused { None } else { Some("2026-12-15T02:05:00Z") },
                ),
            }))
        }
        CommandCall::AutomationRun { work: asked } if asked == work => Ok(json!({
            "user": owner,
            "work": work,
            "run": checked_run,
            "status": "checking",
        })),
        CommandCall::AutomationRemove { work: asked } if asked == work => Ok(json!({
            "user": owner,
            "work": work,
            "removed": true,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let work_text = work.to_string();

    let listed = run(
        &home,
        &credential,
        &["automation", "list", "--bot", &bot.to_string()],
    );
    assert_eq!(
        listed.trim(),
        format!(
            "{work}  Scout ({bot})  daily report  Every 5 minutes  next run 2026-12-15 02:05:00 +00:00 (UTC)  active, failures 0"
        )
    );

    let shown = run(&home, &credential, &["automation", "show", &work_text]);
    assert!(
        shown.starts_with(&format!("Automation {work}: active\n")),
        "{shown}"
    );
    assert!(
        shown.contains("  prompt Report the automation result."),
        "{shown}"
    );
    assert!(shown.contains("  started  "), "{shown}");
    assert!(shown.contains("  checked  "), "{shown}");
    assert!(
        shown.contains("  skipped  the Automation is paused"),
        "{shown}"
    );
    assert!(shown.contains(&format!("  check {check}")), "{shown}");
    assert!(shown.contains("a check found a change"), "{shown}");
    assert!(
        shown.contains("      error the fake Provider failed"),
        "{shown}"
    );

    let paused = run(&home, &credential, &["automation", "pause", &work_text]);
    assert_eq!(
        paused,
        format!("Paused Automation {work} (daily report).\n  next run none\n")
    );
    let resumed = run(&home, &credential, &["automation", "resume", &work_text]);
    assert_eq!(
        resumed,
        format!(
            "Resumed Automation {work} (daily report).\n  next run 2026-12-15 02:05:00 +00:00 (UTC)\n"
        )
    );

    let ran = run(&home, &credential, &["automation", "run", &work_text]);
    assert!(
        ran.starts_with(&format!("Ran Automation {work}.\n")),
        "{ran}"
    );
    assert!(
        ran.contains("  original due time = request time ("),
        "{ran}"
    );
    assert!(
        ran.contains(&format!("  checking run {checked_run} (one Watcher check)")),
        "{ran}"
    );

    let deleted = run(&home, &credential, &["automation", "delete", &work_text]);
    assert_eq!(deleted.trim(), format!("Deleted Automation {work}."));

    // The recorded commands carry the selected Bot and each named change.
    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::AutomationList { bot: Some(asked) } if *asked == bot
        )),
        "the list filter reaches the Space: {commands:?}"
    );
    let paused_states = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::AutomationUpdate(update) => update.paused,
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(paused_states, vec![true, false], "{commands:?}");
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::AutomationRemove { work: asked } if *asked == work
        )),
        "{commands:?}"
    );
    drop(commands);
    space.abort();

    // A refusal from the Space keeps its reason and the command context.
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::AutomationUpdate(_) => Err((
            neha::error::ErrorCode::Forbidden,
            "only the Automation creator or the Bot owner may change it".to_owned(),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let credential = fake_credential(directory.path(), &url);
    let refused = cli(&home, &credential, &["automation", "pause", &work_text]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("only the Automation creator or the Bot owner"),
        "{stderr}"
    );
    space.abort();
}

/// `neha automation` is the only command name; the `standing-work` alias is
/// gone from the parser and from help.
#[tokio::test(flavor = "multi_thread")]
async fn automation_is_the_command_and_standing_work_is_gone() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let bot = Id::new();
    let conversation = Id::new();
    let work = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([{
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": conversation,
        }])),
        CommandCall::AutomationList { bot: asked } => {
            assert_eq!(asked, None, "a bare list names no Bot");
            Ok(json!([automation_view(
                work,
                bot,
                conversation,
                owner,
                "daily report",
                false,
                Some("2026-12-15T02:05:00Z"),
            ),]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let canonical = run(&home, &credential, &["automation", "list"]);
    assert!(canonical.contains(&work.to_string()), "{canonical}");
    let refused = cli(&home, &credential, &["standing-work", "list"]);
    assert!(
        !refused.status.success(),
        "the standing-work alias is removed"
    );
    let catalog = run(&home, &credential, &["--help"]);
    assert!(
        catalog.lines().any(|line| {
            line.trim_start().starts_with("automation")
                && line.contains("List and manage Automations")
        }),
        "{catalog}"
    );
    assert!(!catalog.contains("alias: standing-work"), "{catalog}");
    let help = run(&home, &credential, &["automation", "--help"]);
    assert!(
        help.contains("List Automations"),
        "help names the Automations the command manages: {help}"
    );
    let misspelled = cli(&home, &credential, &["automations", "list"]);
    assert!(!misspelled.status.success(), "a near name is no alias");

    let commands = commands.lock().unwrap();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, CommandCall::AutomationList { .. }))
            .count(),
        1,
        "the entry is listed once: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// Runs the CLI with a payload piped to standard input.
fn cli_with_stdin(
    home: &std::path::Path,
    credential: &std::path::Path,
    arguments: &[&str],
    stdin: &str,
) -> std::process::Output {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut child = super::cli_command(home, credential)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("neha runs");
    child
        .stdin
        .take()
        .expect("the CLI takes stdin")
        .write_all(stdin.as_bytes())
        .expect("the test writes the payload");
    child.wait_with_output().expect("neha finishes")
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_create_sends_a_webhook_trigger_and_reports_the_secret_state() {
    use neha::record::{AutomationTrigger, AutomationWebhook, WebhookAuthMode};
    use neha::surface::CommandCall;

    let owner = Id::new();
    let bot = Id::new();
    let conversation = Id::new();
    let work = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::BotList => Ok(json!([{
            "id": bot,
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": conversation,
        }])),
        CommandCall::AutomationCreate(create) => {
            assert_eq!(create.bot, bot);
            assert_eq!(create.prompt, "Write the release notes.");
            let auth_mode = match &create.trigger {
                AutomationTrigger::Webhook(webhook) => Some(webhook.auth_mode),
                _ => None,
            };
            Ok(json!({
                "user": owner,
                "work": work,
                "next_due": null,
                "name": create.name,
                "auth_mode": auth_mode,
                "secret_configured": false,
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
    let bot_text = bot.to_string();

    let created = run(
        &home,
        &credential,
        &[
            "automation",
            "create",
            "--bot",
            &bot_text,
            "--name",
            "Deploy hook",
            "--webhook",
            "--auth",
            "standard-webhooks",
            "--prompt",
            "Write the release notes.",
        ],
    );
    assert!(
        created.starts_with(&format!("Created Automation {work} (Deploy hook).\n")),
        "{created}"
    );
    assert!(
        created.contains(
            "  when to run When an external request carries a valid Standard Webhooks signature\n"
        ),
        "{created}"
    );
    assert!(created.contains("  auth standard_webhooks\n"), "{created}");
    assert!(
        created.contains(&format!(
            "  secret not configured: generate one with `neha automation webhook secret {work}`\n"
        )),
        "{created}"
    );

    let created_json = run(
        &home,
        &credential,
        &[
            "automation",
            "create",
            "--bot",
            &bot_text,
            "--name",
            "Bearer hook",
            "--webhook",
            "--prompt",
            "Write the release notes.",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&created_json).unwrap();
    assert_eq!(value["work"], json!(work));
    assert_eq!(value["name"], "Bearer hook");
    assert_eq!(value["auth_mode"], "bearer");
    assert_eq!(value["secret_configured"], false);

    // --webhook is exclusive with every other trigger, and --auth needs it.
    let conflict = cli(
        &home,
        &credential,
        &[
            "automation",
            "create",
            "--bot",
            &bot_text,
            "--name",
            "x",
            "--prompt",
            "p",
            "--webhook",
            "--at",
            "2026-12-31T09:00:00Z",
        ],
    );
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(stderr.contains("--webhook"), "{stderr}");
    let missing_webhook = cli(
        &home,
        &credential,
        &[
            "automation",
            "create",
            "--bot",
            &bot_text,
            "--name",
            "x",
            "--prompt",
            "p",
            "--auth",
            "bearer",
        ],
    );
    assert!(!missing_webhook.status.success());
    let stderr = String::from_utf8_lossy(&missing_webhook.stderr);
    assert!(stderr.contains("--webhook"), "{stderr}");

    let commands = commands.lock().unwrap();
    let creates = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::AutomationCreate(create) => {
                Some((create.name.clone(), create.trigger.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        creates,
        vec![
            (
                "Deploy hook".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::StandardWebhooks,
                }),
            ),
            (
                "Bearer hook".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
            ),
        ],
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_webhook_secret_prints_once_and_round_trips() {
    use neha::surface::CommandCall;

    let initial_secret = "nht_initial-secret";
    let rotated_secret = "nht_rotated-secret";
    let work = Id::new();
    let endpoint = format!("https://space.example/hooks/v1/{work}");
    let space_endpoint = endpoint.clone();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::AutomationWebhookSecretGenerate(arguments) if arguments.work == work => {
            if arguments.rotate {
                Ok(json!({
                    "secret": rotated_secret,
                    "auth_mode": "bearer",
                    "endpoint_url": null,
                }))
            } else {
                Ok(json!({
                    "secret": initial_secret,
                    "auth_mode": "bearer",
                    "endpoint_url": space_endpoint.clone(),
                }))
            }
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let work_text = work.to_string();

    let issued = run(
        &home,
        &credential,
        &["automation", "webhook", "secret", &work_text],
    );
    assert!(
        issued.contains(&format!(
            "Webhook secret for Automation {work} (Bearer token):\n"
        )),
        "{issued}"
    );
    assert!(
        issued.contains(&format!("  secret {initial_secret}\n")),
        "{issued}"
    );
    assert!(issued.contains("  auth bearer\n"), "{issued}");
    assert!(
        issued.contains("shown only once and cannot be read again"),
        "{issued}"
    );
    assert!(
        issued.contains(&format!("  endpoint {endpoint}\n")),
        "{issued}"
    );
    assert!(!issued.contains("Remote Access"), "{issued}");

    let rotated = run(
        &home,
        &credential,
        &["automation", "webhook", "secret", &work_text, "--rotate"],
    );
    assert!(
        rotated.contains(&format!("  secret {rotated_secret}\n")),
        "{rotated}"
    );
    assert!(
        rotated.contains("previous secret stopped working immediately"),
        "{rotated}"
    );
    assert!(
        rotated.contains("endpoint not available: this Space has no public address"),
        "{rotated}"
    );
    assert!(
        rotated.contains(&format!("neha automation fire {work}")),
        "{rotated}"
    );
    assert!(rotated.contains("Remote Access"), "{rotated}");

    let json_output = run(
        &home,
        &credential,
        &[
            "automation",
            "webhook",
            "secret",
            &work_text,
            "--rotate",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&json_output).unwrap();
    assert_eq!(value["secret"], rotated_secret);
    assert_eq!(value["auth_mode"], "bearer");
    assert!(value.get("endpoint_url").is_none(), "{value}");

    // The one-time secret reaches the terminal only; the recorded command
    // carries the Automation and rotation flag and never a secret value.
    let commands = commands.lock().unwrap();
    let rotates = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::AutomationWebhookSecretGenerate(arguments) if arguments.work == work => {
                Some(arguments.rotate)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(rotates, vec![false, true, true], "{commands:?}");
    let recorded = format!("{commands:?}");
    assert!(!recorded.contains(initial_secret), "{recorded}");
    assert!(!recorded.contains(rotated_secret), "{recorded}");
    drop(commands);

    let help = run(
        &home,
        &credential,
        &["automation", "webhook", "secret", "--help"],
    );
    assert!(help.contains("--rotate"), "{help}");
    assert!(help.contains("--json"), "{help}");
    assert!(!help.contains("--secret"), "{help}");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_fire_sends_payloads_and_prints_every_result_shape() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let work = Id::new();
    let started_run = Id::new();
    let queued_run = Id::new();
    let deduplicated_run = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::AutomationFire(fire) => match fire.payload.as_deref() {
            Some("started") | Some("{\"release\":42}") | Some("from stdin") | None => Ok(json!({
                "user": owner,
                "work": work,
                "outcome": {"kind": "started", "run": started_run, "check": null},
            })),
            Some("queued") => Ok(json!({
                "user": owner,
                "work": work,
                "firing_id": queued_run,
                "status": "queued",
            })),
            Some("duplicate") => Ok(json!({
                "user": owner,
                "work": work,
                "firing_id": deduplicated_run,
                "status": "deduplicated",
            })),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect payload {other:?}"),
            )),
        },
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let work_text = work.to_string();

    let started = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "started",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&started).unwrap();
    assert_eq!(value["user"], json!(owner));
    assert_eq!(value["work"], json!(work));
    assert_eq!(value["outcome"]["kind"], "started");
    assert_eq!(value["outcome"]["run"], json!(started_run));

    let queued = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "queued",
            "--idempotency-key",
            "release-42",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&queued).unwrap();
    assert_eq!(value["status"], "queued");
    assert_eq!(value["firing_id"], json!(queued_run));

    let deduplicated = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "duplicate",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&deduplicated).unwrap();
    assert_eq!(value["status"], "deduplicated");
    assert_eq!(value["firing_id"], json!(deduplicated_run));

    let human_started = run(
        &home,
        &credential,
        &["automation", "fire", &work_text, "--text", "started"],
    );
    assert_eq!(
        human_started,
        format!("Fired Automation {work}.\n  started run {started_run}\n")
    );
    let human_queued = run(
        &home,
        &credential,
        &["automation", "fire", &work_text, "--text", "queued"],
    );
    assert_eq!(
        human_queued,
        format!(
            "Queued firing {queued_run} for Automation {work}.\n  follow it with `neha run show {queued_run}`\n"
        )
    );

    let payload_path = directory.path().join("payload.json");
    std::fs::write(&payload_path, "{\"release\":42}").unwrap();
    let payload_text = payload_path.to_str().unwrap();
    let from_file = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--payload-file",
            payload_text,
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&from_file).unwrap();
    assert_eq!(value["outcome"]["kind"], "started");
    let explicit_type = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--payload-file",
            payload_text,
            "--content-type",
            "text/plain",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&explicit_type).unwrap();
    assert_eq!(value["outcome"]["kind"], "started");

    let from_stdin = cli_with_stdin(
        &home,
        &credential,
        &["automation", "fire", &work_text, "--stdin", "--json"],
        "from stdin",
    );
    assert!(
        from_stdin.status.success(),
        "{}",
        String::from_utf8_lossy(&from_stdin.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&from_stdin.stdout).unwrap();
    assert_eq!(value["outcome"]["kind"], "started");
    let empty_stdin = cli_with_stdin(
        &home,
        &credential,
        &["automation", "fire", &work_text, "--stdin", "--json"],
        "",
    );
    assert!(
        empty_stdin.status.success(),
        "{}",
        String::from_utf8_lossy(&empty_stdin.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&empty_stdin.stdout).unwrap();
    assert_eq!(value["outcome"]["kind"], "started");

    // A missing payload file fails before reaching the Space.
    let missing = cli(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--payload-file",
            directory.path().join("missing.json").to_str().unwrap(),
            "--json",
        ],
    );
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("cannot read payload file"), "{stderr}");
    let conflicting = cli(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "started",
            "--payload-file",
            payload_text,
        ],
    );
    assert!(!conflicting.status.success());

    let commands = commands.lock().unwrap();
    let fires = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::AutomationFire(fire) => Some((
                fire.payload.clone(),
                fire.content_type.clone(),
                fire.idempotency_key.clone(),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        fires,
        vec![
            (
                Some("started".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (
                Some("queued".to_owned()),
                Some("text/plain".to_owned()),
                Some("release-42".to_owned()),
            ),
            (
                Some("duplicate".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (
                Some("started".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (
                Some("queued".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (
                Some("{\"release\":42}".to_owned()),
                Some("application/json".to_owned()),
                None,
            ),
            (
                Some("{\"release\":42}".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (
                Some("from stdin".to_owned()),
                Some("text/plain".to_owned()),
                None,
            ),
            (None, None, None),
        ],
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_fire_wait_follows_a_started_run_and_reports_waits() {
    use neha::surface::CommandCall;

    let owner = Id::new();
    let bot = Id::new();
    let conversation = Id::new();
    let work = Id::new();
    let started_run = Id::new();
    let reply = Id::new();
    let waiting_run = Id::new();
    let approval = Id::new();
    let failed_run = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::AutomationFire(fire) => match fire.payload.as_deref() {
            Some("waiting") => Ok(json!({
                "user": owner,
                "work": work,
                "outcome": {"kind": "started", "run": waiting_run, "check": null},
            })),
            Some("failed") => Ok(json!({
                "user": owner,
                "work": work,
                "outcome": {"kind": "started", "run": failed_run, "check": null},
            })),
            Some("started") => Ok(json!({
                "user": owner,
                "work": work,
                "outcome": {"kind": "started", "run": started_run, "check": null},
            })),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect payload {other:?}"),
            )),
        },
        CommandCall::RunShow { run: asked } => {
            let mut view = if asked == started_run {
                finished_run_view(started_run, reply)
            } else if asked == waiting_run {
                let mut view = finished_run_view(waiting_run, Id::new());
                view["status"] = json!("waiting");
                view["reply"] = serde_json::Value::Null;
                view["approval"] = json!(approval);
                view
            } else if asked == failed_run {
                let mut view = finished_run_view(failed_run, Id::new());
                view["status"] = json!("failed");
                view["reply"] = serde_json::Value::Null;
                view["error"] = json!("the fake Provider failed");
                view
            } else {
                return Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "the fake Space follows an unknown Run".to_owned(),
                ));
            };
            view["chat"] = json!(conversation);
            view["bot"] = json!(bot);
            Ok(view)
        }
        CommandCall::ConversationRead {
            message: Some(id), ..
        } => {
            assert_eq!(id, reply);
            Ok(json!({
                "messages": [message_view(reply, "Release notes written.")],
                "has_more": false,
            }))
        }
        CommandCall::ConversationRead { .. } => Ok(json!({"messages": [], "has_more": false})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let work_text = work.to_string();

    let waited = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "started",
            "--wait",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&waited).unwrap();
    assert_eq!(value["work"], json!(work));
    assert_eq!(value["firing_id"], json!(started_run));
    assert_eq!(value["run"], json!(started_run));
    assert_eq!(value["status"], "succeeded");
    assert_eq!(value["reply_text"], "Release notes written.");
    assert_eq!(value["waiting"], false);
    assert!(value.get("error").is_none(), "{value}");

    let human = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "started",
            "--wait",
        ],
    );
    assert_eq!(
        human,
        format!(
            "Fired Automation {work}.\n  started run {started_run}\nRelease notes written.\n  run {started_run} (succeeded)\n"
        )
    );

    let waiting = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "waiting",
            "--wait",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&waiting).unwrap();
    assert_eq!(value["firing_id"], json!(waiting_run));
    assert_eq!(value["run"], json!(waiting_run));
    assert_eq!(value["status"], "waiting");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], true);

    let waiting_human = run(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "waiting",
            "--wait",
        ],
    );
    assert!(
        waiting_human.contains(&format!(
            "run {waiting_run} is waiting for approval {approval}; answer with `neha approval allow {approval}`"
        )),
        "{waiting_human}"
    );

    let failed = cli(
        &home,
        &credential,
        &[
            "automation",
            "fire",
            &work_text,
            "--text",
            "failed",
            "--wait",
            "--json",
        ],
    );
    assert!(
        !failed.status.success(),
        "a failed Run still fails the command"
    );
    let value: serde_json::Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(value["run"], json!(failed_run));
    assert_eq!(value["status"], "failed");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], false);
    assert_eq!(value["error"], "the fake Provider failed");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("the fake Provider failed"), "{stderr}");
    space.abort();
}
