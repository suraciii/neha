//! Standing Work CLI output and command assembly through the built CLI.

use super::*;

use neha::id::Id;

/// A Standing Work view the fake Space answers with.
fn standing_work_view(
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
        "prompt": "Report the standing work result.",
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
async fn standing_work_commands_print_their_details_and_send_the_named_change() {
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
        CommandCall::StandingWorkList { .. } => Ok(json!([standing_work_view(
            work,
            bot,
            conversation,
            owner,
            "daily report",
            false,
            Some("2026-12-15T02:05:00Z"),
        ),])),
        CommandCall::StandingWorkHistory { work: asked, limit } if asked == work => {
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
        CommandCall::StandingWorkUpdate(update) if update.work == work => {
            assert!(
                update.name.is_none() && update.trigger.is_none() && update.prompt.is_none(),
                "a pause or resume changes only the paused state: {update:?}"
            );
            let paused = update.paused.expect("a pause or resume names the state");
            Ok(json!({
                "user": owner,
                "work": standing_work_view(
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
        CommandCall::StandingWorkRun { work: asked } if asked == work => Ok(json!({
            "user": owner,
            "work": work,
            "run": checked_run,
            "status": "checking",
        })),
        CommandCall::StandingWorkRemove { work: asked } if asked == work => Ok(json!({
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
        &["standing-work", "list", "--bot", &bot.to_string()],
    );
    assert_eq!(
        listed.trim(),
        format!(
            "{work}  Scout ({bot})  daily report  Every 5 minutes  next run 2026-12-15 02:05:00 +00:00 (UTC)  active, failures 0"
        )
    );

    let shown = run(&home, &credential, &["standing-work", "show", &work_text]);
    assert!(
        shown.starts_with(&format!("Standing Work {work}: active\n")),
        "{shown}"
    );
    assert!(
        shown.contains("  prompt Report the standing work result."),
        "{shown}"
    );
    assert!(shown.contains("  started  "), "{shown}");
    assert!(shown.contains("  checked  "), "{shown}");
    assert!(
        shown.contains("  skipped  the Standing Work is paused"),
        "{shown}"
    );
    assert!(shown.contains(&format!("  check {check}")), "{shown}");
    assert!(shown.contains("a check found a change"), "{shown}");
    assert!(
        shown.contains("      error the fake Provider failed"),
        "{shown}"
    );

    let paused = run(&home, &credential, &["standing-work", "pause", &work_text]);
    assert_eq!(
        paused,
        format!("Paused Standing Work {work} (daily report).\n  next run none\n")
    );
    let resumed = run(&home, &credential, &["standing-work", "resume", &work_text]);
    assert_eq!(
        resumed,
        format!(
            "Resumed Standing Work {work} (daily report).\n  next run 2026-12-15 02:05:00 +00:00 (UTC)\n"
        )
    );

    let ran = run(&home, &credential, &["standing-work", "run", &work_text]);
    assert!(
        ran.starts_with(&format!("Ran Standing Work {work}.\n")),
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

    let deleted = run(&home, &credential, &["standing-work", "delete", &work_text]);
    assert_eq!(deleted.trim(), format!("Deleted Standing Work {work}."));

    // The recorded commands carry the selected Bot and each named change.
    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::StandingWorkList { bot: Some(asked) } if *asked == bot
        )),
        "the list filter reaches the Space: {commands:?}"
    );
    let paused_states = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::StandingWorkUpdate(update) => update.paused,
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(paused_states, vec![true, false], "{commands:?}");
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::StandingWorkRemove { work: asked } if *asked == work
        )),
        "{commands:?}"
    );
    drop(commands);
    space.abort();

    // A refusal from the Space keeps its reason and the command context.
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::StandingWorkUpdate(_) => Err((
            neha::error::ErrorCode::Forbidden,
            "only the Standing Work creator or the Bot owner may change it".to_owned(),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let credential = fake_credential(directory.path(), &url);
    let refused = cli(&home, &credential, &["standing-work", "pause", &work_text]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("only the Standing Work creator or the Bot owner"),
        "{stderr}"
    );
    space.abort();
}

/// `neha automation` is the canonical name; `standing-work` stays an alias
/// that prints the same lines, and help names it so an older script's
/// command still reads as real.
#[tokio::test(flavor = "multi_thread")]
async fn automation_is_the_canonical_name_and_standing_work_stays_its_alias() {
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
        CommandCall::StandingWorkList { bot: asked } => {
            assert_eq!(asked, None, "a bare list names no Bot");
            Ok(json!([standing_work_view(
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
    let alias = run(&home, &credential, &["standing-work", "list"]);
    assert_eq!(canonical, alias, "the alias prints the canonical lines");
    assert!(canonical.contains(&work.to_string()), "{canonical}");
    // The catalog names the alias beside the canonical command, and the
    // alias's own help prints the canonical name.
    let catalog = run(&home, &credential, &["--help"]);
    assert!(
        catalog.lines().any(|line| {
            line.trim_start().starts_with("automation")
                && line.contains("List and manage Automations [alias: standing-work]")
        }),
        "{catalog}"
    );
    let help = run(&home, &credential, &["automation", "--help"]);
    assert!(
        help.contains("List Automations"),
        "help names the Automations the command manages: {help}"
    );
    let alias_help = run(&home, &credential, &["standing-work", "--help"]);
    assert!(
        alias_help.contains("Usage: neha automation"),
        "{alias_help}"
    );
    let misspelled = cli(&home, &credential, &["automations", "list"]);
    assert!(!misspelled.status.success(), "a near name is no alias");

    let commands = commands.lock().unwrap();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, CommandCall::StandingWorkList { .. }))
            .count(),
        2,
        "each entry listed once: {commands:?}"
    );
    drop(commands);
    space.abort();
}
