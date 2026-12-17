//! `neha attention` output through the built CLI against a fake Space.

use super::*;

use neha::id::Id;

/// A waiting Question item the fake Space answers with.
fn waiting_question_item(
    conversation: Id,
    bot: Id,
    run: Id,
    question: Id,
    text: &str,
) -> serde_json::Value {
    serde_json::json!({
        "kind": "question",
        "conversation": conversation,
        "conversation_kind": "chat",
        "bot": bot,
        "run": run,
        "id": question,
        "created_at": "2026-12-15T00:00:00Z",
        "waiting_on": Id::new(),
        "summary": text,
        "question": {
            "question": question,
            "message": Id::new(),
            "run": run,
            "chat": conversation,
            "bot": bot,
            "acting": Id::new(),
            "step": 1,
            "index": 0,
            "call": "call",
            "input": {"text": text},
            "decision": null,
            "answer": null,
            "expired": false,
            "closed": false,
            "expires_at": null,
            "seq": "1",
        },
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_prints_a_waiting_question_and_answers_empty_json() {
    use neha::surface::CommandCall;

    let conversation = Id::new();
    let bot = Id::new();
    let run_id = Id::new();
    let question = Id::new();
    let text = "Which environment should I change?";
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::AttentionList => Ok(serde_json::json!({
            "items": [waiting_question_item(conversation, bot, run_id, question, text)],
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let listed = run(&home, &credential, &["attention"]);
    assert_eq!(
        listed.trim(),
        format!("{question}  question  {bot}  chat {conversation}  {run_id}  {text}")
    );

    // The JSON answer keeps the typed item and its Question payload.
    let parsed: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["attention", "--json"])).unwrap();
    assert_eq!(parsed["items"][0]["kind"], "question");
    assert_eq!(parsed["items"][0]["id"], json!(question));
    assert_eq!(parsed["items"][0]["conversation"], json!(conversation));
    assert_eq!(parsed["items"][0]["conversation_kind"], "chat");
    assert_eq!(parsed["items"][0]["run"], json!(run_id));
    assert_eq!(parsed["items"][0]["question"]["input"]["text"], text);
    space.abort();

    // An empty answer names no wait in both shapes.
    let (url, _commands, space) = fake_space(|command| match command {
        CommandCall::AttentionList => Ok(serde_json::json!({"items": []})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let credential = fake_credential(directory.path(), &url);
    assert_eq!(
        run(&home, &credential, &["attention"]).trim(),
        "Nothing waits for you."
    );
    let empty: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["attention", "--json"])).unwrap();
    assert_eq!(empty["items"], json!([]));
    space.abort();
}
