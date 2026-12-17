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

// The text answer, skip, and stopped-run Question paths are covered at their
// owning layers: `neha-space` `question_expiry` for resume, skip, and close,
// and `cli::tests` for the question command parsing and option mapping.
