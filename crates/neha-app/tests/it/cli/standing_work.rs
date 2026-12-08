//! Standing Work pause, resume, delete, firing and authorization through the built CLI.

use super::*;

/// Creates one Standing Work through the Bot's real tool surface.
fn create_standing_work(
    bot: &QuestionBot,
    script: &Script,
    name: &str,
    when: serde_json::Value,
    prompt: &str,
) -> String {
    script.call(
        "standing_work_create",
        serde_json::json!({"name": name, "when": when, "prompt": prompt}),
    );
    script.say("created");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "create standing work"],
    );
    assert!(sent.contains("created"), "{sent}");
    let listed = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "list", "--bot", &bot.bot],
    );
    listed
        .lines()
        .find(|line| line.contains(&format!("  {name}  ")))
        .map(first_word)
        .unwrap_or_else(|| panic!("the new Standing Work is not listed:\n{listed}"))
}

/// Returns the one list row for a Standing Work.
fn standing_work_line<'a>(listing: &'a str, work: &str) -> &'a str {
    listing
        .lines()
        .find(|line| line.split_whitespace().next() == Some(work))
        .unwrap_or_else(|| panic!("Standing Work {work} is not listed:\n{listing}"))
}

/// Returns the `next run` field from one Standing Work list row.
fn standing_next_run(listing: &str, work: &str) -> String {
    standing_work_line(listing, work)
        .split_once("next run ")
        .unwrap()
        .1
        .split("  ")
        .next()
        .unwrap()
        .to_owned()
}

/// Returns the original due time printed on one Firing line.
fn standing_firing_due(shown: &str, outcome: &str) -> Timestamp {
    let line = shown
        .lines()
        .find(|line| line.contains(&format!("  {outcome}  ")))
        .unwrap_or_else(|| panic!("no {outcome} Firing:\n{shown}"));
    line.split_once("scheduled ")
        .unwrap()
        .1
        .split_once(" [")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .parse()
        .unwrap()
}

/// Waits for a Standing Work detail view without sleeping.
async fn wait_for_standing_show(
    bot: &QuestionBot,
    work: &str,
    ready: impl Fn(&str) -> bool,
) -> String {
    let mut last = String::new();
    let waiting = async {
        loop {
            last = run(&bot.home, &bot.credential, &["standing-work", "show", work]);
            if ready(&last) {
                return last.clone();
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap_or_else(|_| panic!("the Standing Work view did not change:\n{last}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_list_pause_resume_and_delete_follow_the_bot() {
    let (bot, script) = question_bot().await;
    let work = create_standing_work(
        &bot,
        &script,
        "daily report",
        serde_json::json!({"kind": "schedule", "every_seconds": 300}),
        "Report the standing work result.",
    );

    let listed = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    let row = standing_work_line(&listed, &work);
    assert!(row.contains("Scout ("), "{row}");
    assert!(row.contains("daily report"), "{row}");
    assert!(row.contains("Every 5 minutes"), "{row}");
    assert!(row.contains("active, failures 0"), "{row}");
    assert!(standing_next_run(&listed, &work).ends_with("(UTC)"));
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["standing-work", "list", "--bot", &bot.bot],
        ),
        listed
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "show", &work],
    );
    assert!(
        shown.contains("  prompt Report the standing work result."),
        "{shown}"
    );
    assert!(shown.contains("  recent Firings:\n    none"), "{shown}");

    let paused = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "pause", &work],
    );
    assert!(
        paused.starts_with(&format!("Paused Standing Work {work}")),
        "{paused}"
    );
    let paused_list = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    assert!(standing_work_line(&paused_list, &work).contains("paused, failures 0"));
    assert_eq!(standing_next_run(&paused_list, &work), "none");

    let resumed = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "resume", &work],
    );
    assert!(
        resumed.starts_with(&format!("Resumed Standing Work {work}")),
        "{resumed}"
    );
    let resumed_list = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    assert!(standing_work_line(&resumed_list, &work).contains("active, failures 0"));
    assert_ne!(standing_next_run(&resumed_list, &work), "none");

    // A started Firing keeps the Run's later failure and explanation.
    script.fail();
    run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let failed = wait_for_standing_show(&bot, &work, |shown| {
        shown
            .lines()
            .any(|line| line.contains("  started  ") && line.contains("  status failed"))
    })
    .await;
    assert!(
        failed
            .lines()
            .any(|line| line.trim_start().starts_with("error ")),
        "{failed}"
    );

    let deleted = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "delete", &work],
    );
    assert_eq!(deleted.trim(), format!("Deleted Standing Work {work}."));
    assert!(
        !run(&bot.home, &bot.credential, &["standing-work", "list"]).contains(&work),
        "the deleted Standing Work is gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_show_reports_firing_outcomes_and_watcher_checks() {
    let (bot, script) = question_bot().await;
    let workspace = deployed_space_home(&bot.home, &bot.credential)
        .join("workspaces")
        .join(&bot.computer)
        .join(&bot.bot);
    std::fs::create_dir_all(&workspace).unwrap();
    let value = workspace.join("value.txt");
    std::fs::write(&value, "baseline").unwrap();
    let work = create_standing_work(
        &bot,
        &script,
        "watch value",
        serde_json::json!({
            "kind": "watch", "command": "cat value.txt", "every_seconds": 300
        }),
        "Explain the changed value.",
    );
    let requests = script.requests();

    let before = Timestamp::now();
    let ran = run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let after = Timestamp::now();
    assert!(ran.contains("original due time = request time"), "{ran}");
    assert!(ran.contains("checking run "), "{ran}");
    let checked = wait_for_standing_show(&bot, &work, |shown| {
        shown.lines().any(|line| line.contains("  checked  "))
    })
    .await;
    let due = standing_firing_due(&checked, "checked");
    assert!(
        due >= before && due <= after,
        "due {due} not between {before} and {after}"
    );
    assert_eq!(script.requests(), requests, "a quiet check uses no Model");

    std::fs::write(&value, "changed").unwrap();
    script.say("the value changed");
    run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let started = wait_for_standing_show(&bot, &work, |shown| {
        shown
            .lines()
            .any(|line| line.contains("  started  ") && line.contains("  status succeeded"))
            && shown.contains("a check found a change")
    })
    .await;
    assert_eq!(script.requests(), requests + 1);
    assert!(started.contains("  check "), "{started}");

    run(
        &bot.home,
        &bot.credential,
        &["standing-work", "pause", &work],
    );
    let skipped = run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    assert!(
        skipped.contains("skipped: the Standing Work is paused"),
        "{skipped}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "show", &work],
    );
    assert_eq!(shown.matches("  checked  ").count(), 1, "{shown}");
    assert_eq!(shown.matches("  started  ").count(), 1, "{shown}");
    assert_eq!(shown.matches("  skipped  ").count(), 1, "{shown}");
    assert!(shown.contains("a check found a change"), "{shown}");
    assert!(shown.contains("the Standing Work is paused"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_mutations_require_the_creator_or_bot_owner() {
    let (bot, script) = question_bot().await;
    let work = create_standing_work(
        &bot,
        &script,
        "owned",
        serde_json::json!({"kind": "schedule", "every_seconds": 300}),
        "do it",
    );
    let member = bot._directory.path().join("member").join("credential.json");
    let invitation = run(&bot.home, &bot.credential, &["invitation", "create"]);
    run(
        &bot.home,
        &member,
        &["join", &field(&invitation, "Invitation: "), "--name", "Eve"],
    );
    run(
        &bot.home,
        &bot.credential,
        &["bot", "share", &bot.bot, "--user", "Eve"],
    );
    assert!(
        run(
            &bot.home,
            &member,
            &["standing-work", "list", "--bot", &bot.bot]
        )
        .trim()
        .is_empty()
    );

    for command in ["pause", "delete"] {
        let refused = cli(&bot.home, &member, &["standing-work", command, &work]);
        assert!(!refused.status.success(), "a non-creator may not {command}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("only the Standing Work creator or the Bot owner"),
            "stderr: {stderr}"
        );
    }
    assert!(
        standing_work_line(
            &run(&bot.home, &bot.credential, &["standing-work", "list"]),
            &work,
        )
        .contains("active, failures 0")
    );
}
