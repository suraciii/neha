//! Local action approvals, rules, resumes and restarts through the CLI.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_first_local_action_waits_for_approval() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // The action appends, so running it twice would show up in the file; its
    // tab also proves a summary is escaped for the terminal.
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'x\ty' >> proof.txt"}),
    );
    script.say("The proof was approved.");
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    // A non-TTY send reports the waiting run and exits successfully.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write the proof"],
    );
    let (run_id, approval) = waiting_run(&sent);
    assert!(
        sent.contains(&format!("answer with `neha approval allow {approval}`")),
        "{sent}"
    );

    // The run waits, and the approval covers an action that has not started.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
    assert!(
        !shown.contains("action "),
        "an unanswered approval covers an action that has not started:\n{shown}"
    );

    // The list and the show name the pending approval for this Bot.
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    let row = format!(
        "{approval}  {run_id}  {}  shell  first_use_local  shell: printf 'x\\\\ty' >> proof.txt",
        computer.bot
    );
    assert!(listed.lines().any(|line| line == row), "{listed}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  step "), "{shown}");
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(shown.contains("  action "), "{shown}");
    let arguments = "{\"command\":\"printf 'x\\\\ty' >> proof.txt\"}";
    assert!(
        shown.contains(&format!("  arguments {arguments}")),
        "the show names the full action:\n{shown}"
    );
    assert!(
        !shown.contains("  rule "),
        "a first use is not the result of a rule:\n{shown}"
    );

    // The machine owner's always answer covers every Bot of theirs on this
    // Local Computer, so the terminal offers and accepts it.
    let lasting = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert_eq!(
        lasting.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("  reply "), "{shown}");
    // The action started after the answer and ran exactly once.
    assert_eq!(shown.matches("shell (succeeded)").count(), 1, "{shown}");
    assert_eq!(
        std::fs::read_to_string(folder.join("proof.txt")).unwrap(),
        "x\ty",
        "an allowed action runs exactly once"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(
        listed.trim().is_empty(),
        "the answered approval is no longer pending:\n{listed}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(read.contains("Bot: The proof was approved."), "{read}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_action_continues_the_run() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // The denied call reads a fixed result and the Model continues.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> denied.txt"}),
    );
    script.say("I continued without it.");
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "do not do it"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let denied = run(
        &computer.home,
        &computer.credential,
        &["approval", "deny", &approval],
    );
    assert_eq!(
        denied.trim(),
        format!("Denied {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("I continued without it."),
        "the Model continues without the denied action:\n{read}\n{shown}"
    );
    assert!(
        !shown.contains("shell (succeeded)"),
        "a denied action never runs:\n{shown}"
    );
    assert!(
        !folder.join("denied.txt").exists(),
        "a denied action writes nothing"
    );
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tty_card_names_the_scope_and_answers() {
    if !local_computer_ready() {
        return;
    }
    if !tty_available() {
        eprintln!("skipping the TTY card test: script(1) is not available");
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf card"}));
    script.say("The card answered.");
    let mut tty = TtyCli::spawn(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "on the card"],
    );

    // The card names the reason, what Always allow would cover, and whether
    // the action can be undone.
    let card = tty.expect_containing("for shell");
    assert!(card.contains("Approval "), "{card}");
    let reason = tty.expect_containing("reason:");
    assert!(reason.contains("a rule you set"), "{reason}");
    let scope = tty.expect_containing("Always allow covers:");
    assert!(
        scope.contains("shell commands starting with \"printf\""),
        "{scope}"
    );
    let undo = tty.expect_containing("cannot be undone");
    assert!(undo.contains("This action cannot be undone."), "{undo}");

    // Answering on the terminal is a real answer: Always allow derives the rule.
    tty.answer("A");
    let (ok, output) = tty.finish();
    assert!(ok, "the interactive send must finish:\n{output}");
    assert!(output.contains("The card answered."), "{output}");
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    assert!(
        rules.contains("  allow  shell  command-prefix printf"),
        "Always allow on the card creates the rule:\n{rules}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}
