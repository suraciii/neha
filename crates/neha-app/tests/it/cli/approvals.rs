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

    // A lasting answer cannot cover the first use of a Local Computer.
    let lasting = cli(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert!(!lasting.status.success());
    let stderr = String::from_utf8_lossy(&lasting.stderr);
    assert!(
        stderr.contains("a lasting rule cannot cover the first use of a Local Computer"),
        "stderr: {stderr}"
    );

    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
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
async fn a_second_action_does_not_ask_after_an_allow() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> remembered.txt"}),
    );
    script.say("The first action ran.");
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> remembered.txt"}),
    );
    script.say("The second action ran.");
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    // The first use asks; the allow is remembered for this Bot and User.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "first"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        std::fs::read_to_string(folder.join("remembered.txt")).unwrap(),
        "x"
    );

    // The same action does not ask again.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--queue",
            "--chat",
            &computer.chat,
            "second",
        ],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the remembered first use must not ask again:\n{sent}"
    );
    assert!(sent.contains("The second action ran."), "{sent}");
    assert_eq!(
        std::fs::read_to_string(folder.join("remembered.txt")).unwrap(),
        "xx",
        "both actions ran"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allow_rule_answers_the_next_action() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // An Ask rule makes the next matching action wait.
    let added = run(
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
    assert!(
        added.contains(": ask shell (command-prefix \"printf\")"),
        "{added}"
    );
    // A rule makes metacharacters ask, so the command stays a plain form.
    script.call("shell", serde_json::json!({"command": "printf always"}));
    script.say("The always-allowed action ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "always allow"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.contains("  rule  shell: printf always"), "{listed}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  rule "), "{shown}");
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(
        shown.contains("  arguments {\"command\":\"printf always\"}"),
        "{shown}"
    );

    // Always allow answers this approval and derives a lasting allow rule.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("shell (succeeded)"), "{shown}");
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    let rows: Vec<&str> = rules.lines().collect();
    assert_eq!(
        rows.len(),
        1,
        "the derived allow rule replaces the ask rule it covers:\n{rules}"
    );
    assert!(
        rows[0].ends_with("  allow  shell  command-prefix printf"),
        "{rules}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    // A following identical action does not ask.
    script.call("shell", serde_json::json!({"command": "printf always"}));
    script.say("The next action ran without asking.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "again"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the derived allow rule answers the next matching action:\n{sent}"
    );
    assert!(
        sent.contains("The next action ran without asking."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(shown.contains("shell (succeeded)"), "{shown}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_action_ends_the_run() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // A denied run never asks the Model again, so only its tool call is queued.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> denied.txt"}),
    );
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
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "failed");
    assert!(
        shown.contains("  error You denied the action, so I stopped."),
        "{shown}"
    );
    assert!(
        !shown.contains("shell (succeeded)"),
        "a denied action never runs:\n{shown}"
    );
    assert!(
        !folder.join("denied.txt").exists(),
        "a denied action writes nothing"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: You denied the action, so I stopped."),
        "{read}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    // A deny does not spend the first use: the same action asks again, and
    // allowing it then runs it once.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> denied.txt"}),
    );
    script.say("It ran after a second answer.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "try again"],
    );
    assert!(
        sent.contains("is waiting for approval"),
        "a deny leaves the first use unapproved:\n{sent}"
    );
    let (second_run, second_approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &second_approval],
    );
    wait_for_run_status(
        &computer.home,
        &computer.credential,
        &second_run,
        "succeeded",
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("denied.txt")).unwrap(),
        "x",
        "the retried action runs exactly once"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_rule_matches_only_its_command_prefix() {
    if !local_computer_ready() {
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
    script.call("shell", serde_json::json!({"command": "printf matched"}));
    script.say("The matching command ran.");

    // A command with the prefix asks.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "matching"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    // A command without the prefix does not ask.
    script.call("shell", serde_json::json!({"command": "echo unmatched"}));
    script.say("The other command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "other"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "only commands with the prefix should ask:\n{sent}"
    );
    assert!(sent.contains("The other command ran."), "{sent}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_keeps_working_after_the_next_message_queues() {
    if !local_computer_ready() {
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
    // The first Run asks before its action; the second Message queues behind it.
    script.call("shell", serde_json::json!({"command": "printf one"}));
    script.say("The second one finished.");
    script.say("The first one finished.");
    let first = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "first"],
    );
    let (first_run, approval) = waiting_run(&first);

    // A Message sent while the Run waits leaves its approval pending.
    let (second, second_lines, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--queue",
            "--chat",
            &computer.chat,
            "second",
        ],
    );
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "queued (position 1)");
    let waiting = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &first_run],
    );
    assert!(
        waiting.starts_with(&format!("Run {first_run}: waiting")),
        "the first run must keep waiting:\n{waiting}"
    );
    let allowed = cli(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    assert!(second_ok, "the second send failed:\n{second_output}");
    let second_run = first_word(&field(&second_output, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &second_run],
    );
    assert!(
        shown.starts_with(&format!("Run {second_run}: succeeded")),
        "{shown}"
    );

    // The first Run resumes and answers after its action.
    wait_until("the first run to finish", || {
        run(
            &computer.home,
            &computer.credential,
            &["run", "show", &first_run],
        )
        .contains(": succeeded")
    });
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(read.contains("Bot: The second one finished."), "{read}");
    assert!(read.contains("Bot: The first one finished."), "{read}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_approval_survives_a_space_restart() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);
    let added = run(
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
            "touch",
        ],
    );
    let ask = first_word(&field(&added, "Added Approval rule "));
    // A plain command: with a shell rule, a redirection would be ambiguous and
    // would ask without naming that rule.
    script.call(
        "shell",
        serde_json::json!({"command": "touch restarted.txt"}),
    );
    script.say("The action ran after the restart.");

    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "wait through a restart",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The Space restarts while the approval waits.
    computer.restart_space();
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "a restart keeps the waiting run waiting:\n{shown}"
    );
    assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(
        listed.contains(&format!(
            "{approval}  {run_id}  {}  shell  rule  ",
            computer.bot
        )),
        "{listed}"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        shown.contains(&format!("  rule {ask}")),
        "the pending approval still names its rule:\n{shown}"
    );
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(
        shown.contains("  arguments {\"command\":\"touch restarted.txt\"}"),
        "{shown}"
    );

    // The answer after the restart resumes the run, and it runs once.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        shown.matches("shell (succeeded)").count(),
        1,
        "a resumed action runs exactly once:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("restarted.txt")).unwrap(),
        "",
        "the resumed action's side effect is there exactly once"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: The action ran after the restart."),
        "{read}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_allow_rule_wins_over_a_wider_ask_rule() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // A wide Ask rule covers every shell command; a narrower Allow rule wins
    // on the commands it names.
    let added = run(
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
        ],
    );
    assert!(added.trim_end().ends_with(": ask shell"), "{added}");
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "allow",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );

    // The more specific Allow rule answers without asking.
    script.call("shell", serde_json::json!({"command": "printf fine"}));
    script.say("The allowed command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "allowed"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "a narrower allow rule wins over a wider ask rule:\n{sent}"
    );
    assert!(sent.contains("The allowed command ran."), "{sent}");

    // A command only the wide Ask rule matches still asks.
    script.call("shell", serde_json::json!({"command": "echo asked"}));
    script.say("The asked command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "asked"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compound_command_asks_only_when_a_shell_rule_exists() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // With no shell rule, a compound command runs under the default allow.
    script.call(
        "shell",
        serde_json::json!({"command": "printf one; printf two"}),
    );
    script.say("The compound command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "compound"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "with no shell rule the default allows the command:\n{sent}"
    );
    assert!(sent.contains("The compound command ran."), "{sent}");

    // A shell rule makes the prefix match after leading whitespace...
    let added = run(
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
    let ask = first_word(&field(&added, "Added Approval rule "));
    script.call("shell", serde_json::json!({"command": "  printf padded"}));
    script.say("The padded command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "padded"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  rule "), "{shown}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    // ...and a compound command is ambiguous for a prefix rule, so it asks
    // instead of slipping past the rule under another first word.
    script.call(
        "shell",
        serde_json::json!({"command": "echo safe; printf danger"}),
    );
    script.say("The compound command ran after the answer.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "compound again"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    // An ambiguous form is guarded by no single rule, so the approval names
    // none: the User answers the action themselves.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        !shown.contains(&format!("  rule {ask}")),
        "an ambiguous action names no rule:\n{shown}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("shell (succeeded)"), "{shown}");

    drop(computer);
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
    assert!(reason.contains("an Approval rule you set"), "{reason}");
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

#[tokio::test(flavor = "multi_thread")]
async fn a_decided_allow_resumes_after_a_restart_before_the_action() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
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
    script.call("shell", serde_json::json!({"command": "printf resumed"}));
    script.say("It resumed after the restart.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "wait for me"],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The Computer leaves, so the allow can be decided while the pump cannot
    // start the action: the restart below then lands before the action.
    computer.daemon.kill();
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: running")),
        "a decided allow leaves the run ready to resume:\n{shown}"
    );
    assert!(
        !shown.contains("action "),
        "the allow has not started the action yet:\n{shown}"
    );

    // The Space restarts before the action starts; the decided allow survives.
    computer.restart_space_only();
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: running")),
        "a decided allow survives a restart before the action:\n{shown}"
    );
    assert!(!shown.contains("error "), "{shown}");

    // Reconnecting the Computer resumes the run: the action starts, runs, and
    // answers exactly once.
    let mut daemon = ComputerDaemon::spawn(
        &computer.machine,
        &computer.credential,
        &["computer", "run"],
    );
    daemon.expect_line(&format!(
        "Computer {} is running for {}.",
        computer.computer, computer.url
    ));
    wait_for_computer_online(&computer.home, &computer.credential, &computer.computer);
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        shown.matches("shell (succeeded)").count(),
        1,
        "a resumed action runs exactly once:\n{shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert_eq!(
        read.matches("It resumed after the restart.").count(),
        1,
        "the resumed step replies exactly once:\n{read}"
    );

    drop(daemon);
    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_continues_after_a_completed_step() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-recover-")
        .tempdir_in("/var/tmp")
        .expect("the recovery test needs a writable /var/tmp");
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);

    // Step one appends once; the next Model call is held so the Space can stop
    // after the record holds the completed step.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> count.txt"}),
    );
    script.hold("the held answer");
    script.say("The recovered answer.");
    let (sender, receiver) = std::sync::mpsc::channel();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();
    std::thread::spawn(move || {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, "recover this"],
        );
        let _ = sender.send(output);
    });
    // The fixture's first use used the first two replies; request four is the
    // step after our action, so the action's result and step are in the record.
    wait_until("the first step to be recorded", || script.requests() >= 4);

    computer.restart_space();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let read = run(
            &computer.home,
            &computer.credential,
            &["chat", "read", &computer.chat],
        );
        if read.contains("The recovered answer.") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the recovered answer:\n{read}\n\
             count: {:?}",
            std::fs::read_to_string(folder.join("count.txt"))
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read_to_string(folder.join("count.txt")).unwrap(),
        "x",
        "the completed action is replayed, not run again"
    );
    let _ = receiver.recv_timeout(Duration::from_secs(10));

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_replays_a_refused_call_and_runs_the_one_after_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-refused-")
        .tempdir_in("/var/tmp")
        .expect("the recovery test needs a writable /var/tmp");
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);

    // One step has a refused call first, then a valid action. The refusal is
    // recorded as a failed result; a replay must keep it and run the valid
    // action once, not fail the run.
    script.calls(&[
        ("unknown_tool", serde_json::json!({})),
        (
            "shell",
            serde_json::json!({"command": "printf x >> count.txt"}),
        ),
    ]);
    script.hold("the held answer");
    script.say("The recovered answer.");
    let (sender, receiver) = std::sync::mpsc::channel();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();
    std::thread::spawn(move || {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, "recover a refusal"],
        );
        let _ = sender.send(output);
    });
    wait_until("the first step to be recorded", || script.requests() >= 4);

    computer.restart_space();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let read = run(
            &computer.home,
            &computer.credential,
            &["chat", "read", &computer.chat],
        );
        if read.contains("The recovered answer.") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the recovered answer:\n{read}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read_to_string(folder.join("count.txt")).unwrap(),
        "x",
        "the action after a refused call runs exactly once"
    );
    let _ = receiver.recv_timeout(Duration::from_secs(10));

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_at_an_action_already_started_fails_after_a_restart() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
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
            "sleep",
        ],
    );
    // The action is still running when the Space goes away.
    script.call("shell", serde_json::json!({"command": "sleep 3"}));
    script.say("The action finished.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "restart mid-action",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );

    // The approved action starts and stays in flight; a restart now cannot
    // resume it without running the action twice.
    wait_until("the approved action to start", || {
        run(
            &computer.home,
            &computer.credential,
            &["run", "show", &run_id],
        )
        .contains("shell (unknown)")
    });
    computer.restart_space();
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "failed");
    assert!(
        shown.contains("cannot be verified"),
        "a restart after an unverifiable action started must not resume it:\n{shown}"
    );
    assert!(
        !shown.contains("shell (succeeded)"),
        "the action must not be reported as finished:\n{shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: I could not continue after the interruption:"),
        "{read}"
    );
    assert!(
        !read.contains("The action finished."),
        "the Model's next reply must never be used:\n{read}"
    );

    drop(computer);
    provider_task.abort();
}
