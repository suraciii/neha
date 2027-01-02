//! Inline interactive widget Card runtime, redaction, and Library-exclusion tests.

use super::*;

use base64::Engine as _;
use neha::record::{
    CardData, WIDGET_CARD_KIND, WIDGET_MIME_TYPE, WidgetCardInput, WidgetLib, WidgetTheme,
};
use neha_computer::ActionStatus;
use neha_loop::SpaceCall;
use neha_loop::run::Runtime as _;
use neha_loop::tools::PresentWidgetCall;
use serde_json::json;

fn sample_widget(title: &str, html: &str) -> PresentWidgetCall {
    PresentWidgetCall {
        input: WidgetCardInput {
            title: title.to_owned(),
            description: Some("Interactive demo".to_owned()),
            height: Some(360),
            libs: vec![WidgetLib::ChartJs],
            theme: WidgetTheme::App,
        },
        html: html.to_owned(),
    }
}

#[tokio::test]
async fn present_widget_stages_blob_file_and_card_enforces_cap_and_refuses_subagents() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    let call = sample_widget("Compound Interest", "<div><canvas id='c'></canvas></div>");

    // GA: a main Run stages widgets without any lab opt-in.
    for action in [first, second] {
        let answer = rt
            .serve_on(None, action, SpaceCall::PresentWidget(call.clone()))
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    }

    // Third widget in one Run is refused without staging.
    let refused = rt
        .serve_on(None, third, SpaceCall::PresentWidget(call.clone()))
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed);
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most two interactive widgets"),
        "{refused:?}"
    );

    // Verify FileAdded(WIDGET_MIME_TYPE) + MessageAdded(CardData { kind: "widget" }) + Blob bytes.
    let (file_id, sha256) = {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        assert_eq!(cards.len(), 2);
        let drafts = &cards[&first];
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].kind, EventKind::FileAdded);
        assert_eq!(drafts[0].data["media_type"], json!(WIDGET_MIME_TYPE));
        let file_id: Id = serde_json::from_value(drafts[0].data["file"].clone()).unwrap();
        let sha256 = drafts[0].data["sha256"].as_str().unwrap().to_owned();

        assert_eq!(drafts[1].kind, EventKind::MessageAdded);
        let card: CardData = serde_json::from_value(drafts[1].data["card"].clone()).unwrap();
        assert_eq!(card.kind, WIDGET_CARD_KIND);
        assert_eq!(card.file, Some(file_id));
        assert!(card.validate().is_ok());
        (file_id, sha256)
    };

    let stored = space.plane.blobs.get(&sha256).await.unwrap();
    assert_eq!(String::from_utf8(stored).unwrap(), call.html);

    // Committing the internal widget File must keep it out of Library listings and search,
    // while `file_by_id` still reads it for sandbox content delivery.
    let staged_drafts = rt
        .log
        .as_ref()
        .unwrap()
        .cards
        .lock()
        .unwrap()
        .remove(&first)
        .unwrap();
    space
        .record(Id::new(), "commit-widget-card", staged_drafts, json!({}))
        .await;
    let reader = space.plane.store.reader();
    assert!(reader.file_by_id(file_id).await.unwrap().is_some());
    assert!(
        reader
            .files_page(chat, None, 50)
            .await
            .unwrap()
            .into_iter()
            .all(|f| f.id != file_id),
        "widget HTML files must not appear in files_page"
    );
    assert!(
        reader
            .page_library(bot)
            .await
            .unwrap()
            .files
            .into_iter()
            .all(|f| f.id != file_id),
        "widget HTML files must not appear in page_library"
    );
    assert!(
        reader
            .search_files("compound", &[chat], None, None, 20)
            .await
            .unwrap()
            .into_iter()
            .all(|m| m.file.id != file_id),
        "widget HTML files must not appear in search_files"
    );

    // A Subagent Run is refused at runtime.
    rt.log.as_ref().unwrap().cards.lock().unwrap().clear();
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().subagent = Some(Id::new());
    }
    let subagent = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(call.clone()))
        .await
        .unwrap();
    assert_eq!(subagent.status, ActionStatus::Failed);
    assert!(
        subagent
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Subagent"),
        "{subagent:?}"
    );

    // Previously committed widget history stays readable.
    assert!(
        reader.file_by_id(file_id).await.unwrap().is_some(),
        "prior widget history stays readable"
    );
}

#[tokio::test]
async fn present_widget_scrubs_vault_secrets_rejects_base64_smuggling_and_redacts_run_reply() {
    use neha_bot::run::ReasoningRedactor as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "sk-widget-secret-88888";
    let _entry = save_environment_credential(&space, owner, "widget-secret", secret).await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    // Plaintext secret in title/html is scrubbed before Blob write.
    let action = Id::new();
    let ok = rt
        .serve_on(
            None,
            action,
            SpaceCall::PresentWidget(sample_widget(
                &format!("Dashboard {secret}"),
                &format!("<div>Token: {secret}</div>"),
            )),
        )
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
    let (sha256, card_str) = {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let sha = cards[&action][0].data["sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let card = cards[&action][1].data["card"].to_string();
        (sha, card)
    };
    let blob_html = String::from_utf8(space.plane.blobs.get(&sha256).await.unwrap()).unwrap();
    assert!(!card_str.contains(secret), "card leaked secret: {card_str}");
    assert!(
        !blob_html.contains(secret),
        "blob leaked secret: {blob_html}"
    );

    // Base64-encoded secret in HTML is refused fail-closed across common
    // smuggling shapes: tag body, attribute RHS (`data-k=<b64>`), JS comment
    // (`//<b64>`), line-wrapped `atob("...\n...")`, and short 6-byte secrets.
    let short_secret = "s3cr3t";
    let _short_entry =
        save_environment_credential(&space, owner, "short-secret", short_secret).await;
    let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
    let encoded_short = base64::engine::general_purpose::STANDARD.encode(short_secret);
    let wrapped = format!("{}\n{}", &encoded[..10], &encoded[10..]);
    for payload in [
        format!("<div>{encoded}</div>"),
        format!("<div data-k={encoded}>hi</div>"),
        format!("<script>//{encoded}</script>"),
        format!("<script>atob(\"{wrapped}\")</script>"),
        format!("<div>{encoded_short}</div>"),
    ] {
        let smuggled = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentWidget(sample_widget("Smuggled", &payload)),
            )
            .await
            .unwrap();
        assert_eq!(
            smuggled.status,
            ActionStatus::Failed,
            "base64 smuggling must fail closed for: {payload}"
        );
    }

    // Pre-write RunReply scrubber strips raw HTML and fails closed on smuggled secrets.
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );
    let scrubbed_reply = redactor
        .scrub_present_widget(&json!({
            "title": format!("Calc {secret}"),
            "html": format!("<div>{secret}</div>"),
            "description": "Clean summary"
        }))
        .await;
    assert_eq!(
        scrubbed_reply.get("html"),
        None,
        "raw HTML must not bloat RunReply"
    );
    assert!(scrubbed_reply.get("html_bytes").is_some());
    assert!(!scrubbed_reply.to_string().contains(secret));

    let redacted_smuggled = redactor
        .scrub_present_widget(&json!({
            "title": "Bad",
            "html": format!("<div>{encoded}</div>")
        }))
        .await;
    assert_eq!(redacted_smuggled, json!({"redacted": true}));
}

#[tokio::test]
async fn present_widget_and_visual_page_guide_are_ga_for_main_runs_and_refused_for_subagents() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let read_visual_page = || SpaceCall::Skill {
        name: "neha:doc".to_owned(),
        reference: Some("visual-page".to_owned()),
    };
    let widget_call = || sample_widget("Live Chart", "<div>ok</div>");

    // A non-Subagent Run reads `visual-page` and posts a widget by default.
    let guide = rt
        .serve_on(None, Id::new(), read_visual_page())
        .await
        .unwrap();
    assert_eq!(guide.status, ActionStatus::Succeeded, "{guide:?}");
    assert!(
        guide.output.text.contains("present_widget"),
        "visual-page guide body is returned: {}",
        guide.output.text
    );
    let widget = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(widget_call()))
        .await
        .unwrap();
    assert_eq!(widget.status, ActionStatus::Succeeded, "{widget:?}");

    // A Subagent is refused both.
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().subagent = Some(Id::new());
    }
    let guide_subagent = rt
        .serve_on(None, Id::new(), read_visual_page())
        .await
        .unwrap();
    assert_eq!(
        guide_subagent.status,
        ActionStatus::Failed,
        "a Subagent cannot read visual-page: {guide_subagent:?}"
    );
    let widget_subagent = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(widget_call()))
        .await
        .unwrap();
    assert_eq!(
        widget_subagent.status,
        ActionStatus::Failed,
        "a Subagent cannot present a widget: {widget_subagent:?}"
    );
}
