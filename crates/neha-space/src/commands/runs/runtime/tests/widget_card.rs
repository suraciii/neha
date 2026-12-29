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

async fn set_interactive_widgets_lab(space: &TestSpace, owner: Id, enabled: Option<bool>) {
    let mut owner_account = crate::commands::fixtures::account(false);
    owner_account.id = owner;
    crate::commands::feature_flags::labs_set_command(
        &space.context().accounts_env(),
        &owner_account,
        Id::new(),
        "set-interactive-widgets-lab".into(),
        neha::surface::LabsSet {
            key: neha::flags::FeatureFlag::InteractiveWidgets
                .as_key()
                .to_owned(),
            enabled,
        },
    )
    .await
    .unwrap();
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

    // Disabled by default: present_widget fails closed until the acting User
    // opts into the `interactive_widgets` experimental feature.
    let disabled = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(call.clone()))
        .await
        .unwrap();
    assert_eq!(disabled.status, ActionStatus::Failed);
    assert!(
        disabled
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("interactive views are disabled"),
        "{disabled:?}"
    );
    assert!(
        rt.log.as_ref().unwrap().cards.lock().unwrap().is_empty(),
        "refused call must not stage any widget card"
    );

    // Enable the User-scoped Lab for `owner`.
    set_interactive_widgets_lab(&space, owner, Some(true)).await;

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

    // Turning the Lab back off refuses new widgets immediately while keeping
    // previously committed widget files readable.
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().subagent = None;
    }
    set_interactive_widgets_lab(&space, owner, Some(false)).await;
    let opted_out = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(call))
        .await
        .unwrap();
    assert_eq!(opted_out.status, ActionStatus::Failed);
    assert!(
        opted_out
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("interactive views are disabled"),
        "{opted_out:?}"
    );
    assert!(
        reader.file_by_id(file_id).await.unwrap().is_some(),
        "disabling interactive_widgets must keep prior widget history readable"
    );
}

#[tokio::test]
async fn present_widget_scrubs_vault_secrets_rejects_base64_smuggling_and_redacts_run_reply() {
    use neha_bot::run::ReasoningRedactor as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    set_interactive_widgets_lab(&space, owner, Some(true)).await;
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

struct LiveDeploymentFlags(std::sync::RwLock<neha::flags::FlagRuleSet>);

impl LiveDeploymentFlags {
    fn new(ruleset: neha::flags::FlagRuleSet) -> Self {
        Self(std::sync::RwLock::new(ruleset))
    }

    fn set(&self, flag: neha::flags::FeatureFlag, rule: neha::flags::FlagRule) {
        self.0.write().unwrap().set(flag, rule);
    }
}

impl crate::seam::DeploymentFlags for LiveDeploymentFlags {
    fn ruleset(&self) -> std::sync::Arc<neha::flags::FlagRuleSet> {
        std::sync::Arc::new(self.0.read().unwrap().clone())
    }
}

#[tokio::test]
async fn present_widget_and_visual_page_guide_obey_live_user_lab_and_force_off_veto() {
    let live_flags = std::sync::Arc::new(LiveDeploymentFlags::new(neha::flags::FlagRuleSet::new()));
    let space = TestSpace::builder()
        .deployment_flags(
            std::sync::Arc::clone(&live_flags) as std::sync::Arc<dyn crate::seam::DeploymentFlags>
        )
        .open()
        .await;
    let (space, owner, computer, bot, chat, run) = seed_protocol_space(space).await;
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

    // 1. Disabled by default: both `skill("neha:doc", "visual-page")` and
    //    `present_widget` fail closed.
    let guide_off = rt
        .serve_on(None, Id::new(), read_visual_page())
        .await
        .unwrap();
    assert_eq!(guide_off.status, ActionStatus::Failed, "{guide_off:?}");
    let widget_off = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(widget_call()))
        .await
        .unwrap();
    assert_eq!(widget_off.status, ActionStatus::Failed, "{widget_off:?}");

    // 2. Opting in enables both `visual-page` and `present_widget` for the Run.
    set_interactive_widgets_lab(&space, owner, Some(true)).await;
    rt.log
        .as_mut()
        .unwrap()
        .parts
        .capabilities
        .interactive_widgets = true;
    let guide_on = rt
        .serve_on(None, Id::new(), read_visual_page())
        .await
        .unwrap();
    assert_eq!(guide_on.status, ActionStatus::Succeeded, "{guide_on:?}");
    assert!(
        guide_on.output.text.contains("present_widget"),
        "visual-page guide body must be returned when opted in: {}",
        guide_on.output.text
    );
    let widget_on = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(widget_call()))
        .await
        .unwrap();
    assert_eq!(widget_on.status, ActionStatus::Succeeded, "{widget_on:?}");

    // 3. Operator live `ForceOff` kill switch vetoes the opted-in User
    //    mid-Run across BOTH `visual-page` guide reads and `present_widget`.
    live_flags.set(
        neha::flags::FeatureFlag::InteractiveWidgets,
        neha::flags::FlagRule::ForceOff,
    );
    let guide_vetoed = rt
        .serve_on(None, Id::new(), read_visual_page())
        .await
        .unwrap();
    assert_eq!(
        guide_vetoed.status,
        ActionStatus::Failed,
        "live ForceOff must immediately block visual-page guide: {guide_vetoed:?}"
    );
    let widget_vetoed = rt
        .serve_on(None, Id::new(), SpaceCall::PresentWidget(widget_call()))
        .await
        .unwrap();
    assert_eq!(
        widget_vetoed.status,
        ActionStatus::Failed,
        "live ForceOff must immediately veto present_widget: {widget_vetoed:?}"
    );
    assert!(
        widget_vetoed
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("interactive views are disabled"),
        "{widget_vetoed:?}"
    );
}
