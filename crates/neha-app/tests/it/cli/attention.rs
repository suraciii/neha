//! `neha attention` through the built CLI and a real Space.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn attention_lists_a_waiting_question_and_answers_json() {
    let (bot, script) = question_bot().await;
    script.call(
        "ask_user",
        json!({"text": "Which environment should I change?"}),
    );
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

    let listed = run(&bot.home, &bot.credential, &["attention"]);
    let row = format!(
        "{question}  question  {}  chat {}  {run_id}  Which environment should I change?",
        bot.bot, bot.chat
    );
    assert_eq!(listed.trim(), row);

    // The JSON answer carries the typed item and its Question payload.
    let json = run(&bot.home, &bot.credential, &["attention", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["items"][0]["kind"], "question");
    assert_eq!(parsed["items"][0]["id"], json!(question));
    assert_eq!(parsed["items"][0]["conversation"], json!(bot.chat));
    assert_eq!(parsed["items"][0]["conversation_kind"], "chat");
    assert_eq!(parsed["items"][0]["run"], json!(run_id));
    assert_eq!(
        parsed["items"][0]["question"]["input"]["text"],
        "Which environment should I change?"
    );

    // Answering the Question drops it from the live list.
    run(
        &bot.home,
        &bot.credential,
        &["question", "answer", &question, "Staging"],
    );
    let listed = run(&bot.home, &bot.credential, &["attention"]);
    assert_eq!(listed.trim(), "Nothing waits for you.");
    let empty = run(&bot.home, &bot.credential, &["attention", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&empty).unwrap();
    assert_eq!(parsed["items"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_names_no_wait_in_an_idle_chat() {
    let (bot, _script) = question_bot().await;
    let listed = run(&bot.home, &bot.credential, &["attention"]);
    assert_eq!(listed.trim(), "Nothing waits for you.");
}
