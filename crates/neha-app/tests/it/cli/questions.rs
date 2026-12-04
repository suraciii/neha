//! Question waits and their answers through the built CLI.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn question_list_show_and_option_answer_follow_the_waiting_run() {
    let (bot, script) = question_bot().await;
    let input = serde_json::json!({
        "text": "Which environment should I change?",
        "options": ["Staging", "Production"],
        "detail": "Choose carefully.",
    });
    script.call("ask_user", input);
    script.say("I will change Staging.");

    let sent = run(
        &bot.home,
        &bot.credential,
        &[
            "chat",
            "send",
            "--chat",
            &bot.chat,
            "change the environment",
        ],
    );
    let (run_id, question) = waiting_question(&sent);
    assert!(
        sent.contains(&format!(
            "answer with `neha chat send --chat {} <text>`",
            bot.chat
        )),
        "{sent}"
    );
    assert!(
        sent.contains(&format!("neha question skip {question}")),
        "{sent}"
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &run_id]);
    assert!(shown.contains(&format!("  question {question}")), "{shown}");

    let listed = run(&bot.home, &bot.credential, &["question", "list"]);
    assert!(
        listed.contains(&format!("{question}  {run_id}  Scout (")),
        "{listed}"
    );
    assert!(
        listed.contains("Which environment should I change?"),
        "{listed}"
    );
    assert!(listed.contains("1. Staging  2. Production"), "{listed}");
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["question", "list", "--chat", &bot.chat],
        ),
        listed
    );
    let shown = run(&bot.home, &bot.credential, &["question", "show", &question]);
    assert!(
        shown.starts_with(&format!("Question {question}: waiting")),
        "{shown}"
    );
    assert!(shown.contains(&format!("  run {run_id}")), "{shown}");
    assert!(shown.contains(&format!("  chat {}", bot.chat)), "{shown}");
    assert!(shown.contains("  detail Choose carefully."), "{shown}");
    assert!(shown.contains("  option 1 Staging"), "{shown}");
    assert!(shown.contains("  option 2 Production"), "{shown}");

    let answered = run(
        &bot.home,
        &bot.credential,
        &[
            "question",
            "answer",
            &question,
            "--option",
            "1",
            "Only this account",
        ],
    );
    assert_eq!(
        answered.trim(),
        format!("Answered {question} for run {run_id}.")
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &run_id]);
    assert!(
        !shown.starts_with(&format!("Run {run_id}: waiting")),
        "the answer resumes the run:\n{shown}"
    );
    let shown = run(&bot.home, &bot.credential, &["question", "show", &question]);
    assert!(
        shown.starts_with(&format!("Question {question}: answered")),
        "{shown}"
    );
    assert!(
        shown.contains("  answer text Staging\\nOnly this account"),
        "{shown}"
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(read.contains("User: Staging"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_text_answer_resumes_the_run() {
    let (bot, script) = question_bot().await;
    script.call(
        "ask_user",
        serde_json::json!({"text": "Which environment?"}),
    );
    script.say("I will use Staging.");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "choose an environment"],
    );
    let (answered_run, answered_question) = waiting_question(&sent);
    run(
        &bot.home,
        &bot.credential,
        &["question", "answer", &answered_question, "Use Staging"],
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &answered_run]);
    assert!(
        !shown.starts_with(&format!("Run {answered_run}: waiting")),
        "the text answer resumes the run:\n{shown}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["question", "show", &answered_question],
    );
    assert!(
        shown.starts_with(&format!("Question {answered_question}: answered")),
        "{shown}"
    );
    assert!(shown.contains("  answer text Use Staging"), "{shown}");
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(read.contains("User: Use Staging"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_skip_resumes_the_run_without_a_user_message() {
    let (bot, script) = question_bot().await;
    script.call("ask_user", serde_json::json!({"text": "Continue?"}));
    script.say("I continued without an answer.");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "continue"],
    );
    let (skipped_run, skipped_question) = waiting_question(&sent);
    let skipped = run(
        &bot.home,
        &bot.credential,
        &["question", "skip", &skipped_question],
    );
    assert_eq!(
        skipped.trim(),
        format!("Skipped {skipped_question} for run {skipped_run}.")
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &skipped_run]);
    assert!(
        !shown.starts_with(&format!("Run {skipped_run}: waiting")),
        "the skip resumes the run:\n{shown}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["question", "show", &skipped_question],
    );
    assert!(
        shown.starts_with(&format!("Question {skipped_question}: skipped")),
        "{shown}"
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(!read.contains("User: skipped"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_leaves_no_waiting_question_row() {
    let (bot, script) = question_bot().await;
    script.call("ask_user", serde_json::json!({"text": "Continue?"}));
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "continue"],
    );
    let (run_id, question) = waiting_question(&sent);
    run(&bot.home, &bot.credential, &["run", "stop", &run_id]);
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "show", &question])
            .starts_with(&format!("Question {question}: closed"))
    );
}
