//! View Card image authorization and URL scrubbing regressions.

use super::*;

use neha::record::ViewCardInput;
use serde_json::{Value, json};

fn image_node(file_id: Id) -> Value {
    json!({"kind": "image", "file_id": file_id})
}

fn image_card(title: &str, body: Vec<Value>) -> ViewCardInput {
    serde_json::from_value(json!({"title": title, "body": body})).unwrap()
}

fn file_added(author: Author, chat: Id, file: Id, name: &str, media_type: &str) -> EventDraft {
    EventDraft::new(
        EventKind::FileAdded,
        author,
        json!({
            "file": file,
            "chat": chat,
            "name": name,
            "media_type": media_type,
            "size": 12,
            "sha256": "a".repeat(64),
        }),
    )
}

#[tokio::test]
async fn present_card_requires_image_files_in_the_run_conversation_and_safe_rasters() {
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let other_user = Id::new();
    let other_chat = Id::new();
    let computer2 = Id::new();
    let bot2 = Id::new();
    let chat2 = Id::new();
    let board = Id::new();
    let other_user_png = Id::new();
    let other_chat_png = Id::new();
    let board_png = Id::new();
    let svg = Id::new();
    let pdf = Id::new();
    let opaque = Id::new();
    let png = Id::new();
    let png_with_params = Id::new();
    let deleted_png = Id::new();
    space
        .record(
            Id::new(),
            "view-card-image-scopes",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other_user),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(other_user),
                    json!({"chat": other_chat, "owner": other_user, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer2,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/second-workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot2,
                        "owner": owner,
                        "name": "Helper",
                        "computer": computer2,
                        "chat": chat2,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat2, "owner": owner, "bot": bot2}),
                ),
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "owner": owner,
                        "name": "Roadmap",
                        "standalone": true,
                        "claimants": [],
                        "tags": [],
                    }),
                ),
                file_added(
                    Author::User(other_user),
                    other_chat,
                    other_user_png,
                    "someone-else.png",
                    "image/png",
                ),
                file_added(
                    Author::User(owner),
                    chat2,
                    other_chat_png,
                    "second-chat.png",
                    "image/png",
                ),
                file_added(
                    Author::User(owner),
                    board,
                    board_png,
                    "board.png",
                    "image/png",
                ),
                file_added(
                    Author::User(owner),
                    chat,
                    svg,
                    "diagram.svg",
                    "image/svg+xml",
                ),
                file_added(
                    Author::User(owner),
                    chat,
                    pdf,
                    "report.pdf",
                    "application/pdf",
                ),
                file_added(
                    Author::User(owner),
                    chat,
                    opaque,
                    "payload.bin",
                    "application/octet-stream",
                ),
                file_added(Author::User(owner), chat, png, "checkout.png", "image/png"),
                file_added(
                    Author::User(owner),
                    chat,
                    png_with_params,
                    "scan.png",
                    "IMAGE/PNG; charset=binary",
                ),
                file_added(
                    Author::User(owner),
                    board,
                    deleted_png,
                    "deleted.png",
                    "image/png",
                ),
                EventDraft::new(
                    EventKind::FileDeleted,
                    Author::User(owner),
                    json!({"file": deleted_png, "chat": board}),
                ),
            ],
            json!({}),
        )
        .await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let missing = "referenced image file was not found in this conversation";
    let unsafe_type = "PNG, JPEG, WebP, or GIF";
    let cases = [
        (
            "another User's Chat",
            image_card(
                "Elsewhere",
                vec![json!({
                    "kind": "fold",
                    "title": "Details",
                    "body": [image_node(other_user_png)],
                })],
            ),
            missing,
        ),
        (
            "another Chat, nested in a Row",
            image_card(
                "Second Chat",
                vec![json!({
                    "kind": "row",
                    "items": [image_node(other_chat_png), {"kind": "text", "text": "side by side"}],
                })],
            ),
            missing,
        ),
        (
            "a standalone Board, nested in Tabs",
            image_card(
                "Board",
                vec![json!({
                    "kind": "tabs",
                    "items": [
                        {"label": "Board", "body": [image_node(board_png)]},
                        {"label": "Notes", "body": [{"kind": "text", "text": "notes"}]},
                    ],
                })],
            ),
            missing,
        ),
        (
            "an SVG File",
            image_card("Vector", vec![image_node(svg)]),
            unsafe_type,
        ),
        (
            "a PDF File",
            image_card("Report", vec![image_node(pdf)]),
            unsafe_type,
        ),
        (
            "an opaque File",
            image_card("Payload", vec![image_node(opaque)]),
            unsafe_type,
        ),
    ];
    for (label, card, expected) in cases {
        let refused = rt
            .serve_on(None, Id::new(), SpaceCall::PresentCard(card))
            .await
            .unwrap();
        assert_eq!(refused.status, ActionStatus::Failed, "{label}: {refused:?}");
        assert!(
            refused
                .error
                .as_deref()
                .unwrap_or_default()
                .contains(expected),
            "{label}: {refused:?}"
        );
    }
    assert!(
        rt.log.as_ref().unwrap().cards.lock().unwrap().is_empty(),
        "a refused image Card stages nothing"
    );

    // A safe raster image of the Run's own Conversation passes and is kept,
    // including when the same File id appears twice in one Card.
    let action = Id::new();
    let accepted = rt
        .serve_on(
            None,
            action,
            SpaceCall::PresentCard(image_card(
                "Checkout",
                vec![
                    json!({"kind": "metric", "label": "Total", "value": "$200"}),
                    image_node(png),
                    image_node(png),
                    image_node(png_with_params),
                ],
            )),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status, ActionStatus::Succeeded, "{accepted:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        assert_eq!(cards.len(), 1);
        let staged = cards[&action][0].data["card"].to_string();
        assert!(staged.contains(&png.to_string()), "{staged}");
        assert!(
            staged.contains(&png_with_params.to_string()),
            "a media type with a parameter and uppercase letters is a safe raster: {staged}"
        );
    }

    // On a Board Run, an active Board raster image passes while a deleted
    // Board File is refused with the same non-oracle missing-file error.
    let (board_inner, _board_outgoing, _board_link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut board_rt = runtime(
        &space,
        (owner, computer, bot, board, run),
        board_inner,
        &groups,
    );
    board_rt.plane = Some(&space.plane);
    let refused_deleted = board_rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentCard(image_card("Deleted", vec![image_node(deleted_png)])),
        )
        .await
        .unwrap();
    assert_eq!(refused_deleted.status, ActionStatus::Failed);
    assert!(
        refused_deleted
            .error
            .as_deref()
            .unwrap_or_default()
            .contains(missing),
        "a deleted Board File must be refused with the fixed missing error: {refused_deleted:?}"
    );
    let accepted_board = board_rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentCard(image_card("Board shot", vec![image_node(board_png)])),
        )
        .await
        .unwrap();
    assert_eq!(
        accepted_board.status,
        ActionStatus::Succeeded,
        "{accepted_board:?}"
    );
}

#[tokio::test]
async fn present_card_refuses_urls_that_secret_scrubbing_would_rewrite() {
    use base64::Engine as _;
    use neha_bot::run::ReasoningRedactor as _;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "[SECRET_7a1f33ad]";
    let _entry = save_environment_credential(&space, owner, "site-key", secret).await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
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

    let card_with_urls = |url: &str, action_url: Option<&str>| -> ViewCardInput {
        let actions: Vec<Value> = action_url
            .map(|url| vec![json!({"kind": "link", "label": "Open site", "url": url})])
            .unwrap_or_default();
        serde_json::from_value(json!({
            "title": "Listing",
            "body": [{"kind": "detail", "label": "Item", "value": "Widget", "url": url}],
            "actions": actions,
        }))
        .unwrap()
    };
    let raw_args = |url: &str| {
        json!({
            "title": "Listing",
            "body": [{"kind": "detail", "label": "Item", "value": "Widget", "url": url}],
        })
    };

    let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
    let percent = neha::redact::percent_encoded(secret);
    for url in [
        format!("https://example.com/checkout?key={secret}"),
        format!("https://example.com/checkout?key={encoded}"),
        format!("https://example.com/checkout?key={percent}"),
    ] {
        let refused = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentCard(card_with_urls(&url, None)),
            )
            .await
            .unwrap();
        assert_eq!(refused.status, ActionStatus::Failed, "{url}: {refused:?}");
        assert!(
            refused
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("credential"),
            "{url}: {refused:?}"
        );
        assert_eq!(
            redactor.scrub_present_card(&raw_args(&url)).await,
            json!({"redacted": true}),
            "the pre-write RunReply path must fail closed for {url}"
        );
    }
    let nested = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentCard(
                serde_json::from_value(json!({
                    "title": "Listing",
                    "body": [{
                        "kind": "fold",
                        "title": "Details",
                        "body": [{
                            "kind": "detail",
                            "label": "Item",
                            "value": "Widget",
                            "url": format!("https://example.com/checkout?key={secret}"),
                        }],
                    }],
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(nested.status, ActionStatus::Failed, "{nested:?}");
    assert!(
        nested
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("credential"),
        "{nested:?}"
    );
    assert!(
        rt.log.as_ref().unwrap().cards.lock().unwrap().is_empty(),
        "a URL carrying a credential stages nothing"
    );

    // The footer link URL is guarded the same way.
    let dirty_action = format!("https://example.com/checkout?key={secret}");
    let refused = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentCard(card_with_urls(
                "https://example.com/item/1",
                Some(&dirty_action),
            )),
        )
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("credential"),
        "{refused:?}"
    );

    // Clean Detail and Link URLs pass both the staging and pre-write paths.
    let clean_detail = "https://example.com/item/1";
    let clean_action = "https://example.com/cart";
    let accepted = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentCard(card_with_urls(clean_detail, Some(clean_action))),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status, ActionStatus::Succeeded, "{accepted:?}");
    let scrubbed = redactor
        .scrub_present_card(&json!({
            "title": "Listing",
            "body": [
                {"kind": "detail", "label": "Item", "value": "Widget", "url": clean_detail}
            ],
            "actions": [{"kind": "link", "label": "Open site", "url": clean_action}],
        }))
        .await;
    assert_eq!(scrubbed["body"][0]["url"], json!(clean_detail));
    assert_eq!(scrubbed["actions"][0]["url"], json!(clean_action));
}
