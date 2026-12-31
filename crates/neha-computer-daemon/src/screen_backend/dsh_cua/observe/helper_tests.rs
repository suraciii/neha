use std::sync::{Arc, Mutex};

use super::super::actions::{perform_action, type_secret};
use super::super::activity::ensure_no_activity;
use super::super::agent::{ActivityWindow, BotAppState, protected_app_identity};
use super::super::protocol::ClientConfig;
use super::super::test_support::FakeHelper;
use super::*;
use base64::Engine as _;
use neha::computer::{
    APP_NOT_AUTHORIZED_CODE, AppAction, AppModifier, AppMouseButton, FOREGROUND_NOT_ALLOWED_CODE,
    PROTECTED_APP_REFUSAL,
};

const WINDOW: &str = r#"{"windowId":"w1","appName":"Notes","title":"Doc","bounds":{"x":10.0,"y":20.0,"width":1000.0,"height":500.0},"isOnScreen":true,"onCurrentSpace":true}"#;

fn tiny_png() -> (Vec<u8>, String) {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut bytes);
    encoder
        .write_image(
            &[10, 20, 30, 200, 100, 50, 1, 2, 3, 4, 5, 6],
            2,
            2,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    (bytes, encoded)
}

fn base_handler(
    windows: Arc<Mutex<Vec<Value>>>,
    activity: Arc<Mutex<Vec<Value>>>,
) -> impl Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static {
    let (_, png) = tiny_png();
    move |method, params| match method {
        "listApps" => Ok(json!([{
            "id": "app-id-1",
            "name": "Notes",
            "identity": "/Applications/Notes.app",
            "isRunning": true,
        }])),
        "getApp" => Ok(json!({
            "appHandle": "h1",
            "name": "Notes",
            "bundleId": "com.apple.Notes",
            "running": true,
        })),
        "listWindows" => Ok(Value::Array(windows.lock().unwrap().clone())),
        "getState" => {
            let window = windows.lock().unwrap()[0].clone();
            Ok(json!({
                "appHandle": "h1",
                "windowId": params.get("windowId").cloned().unwrap_or(Value::Null),
                "snapshotId": "snap-1",
                "tree": "AX scope=window\n  - [0] AXWindow \"Doc\"\n    - [4] AXButton \"Save\"\n    - [5] AXButton \"Cancel\"\n    - [One child could not be read.]",
                "windows": [window],
                "elements": [
                    {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                    {"elementId": "4", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false},
                    {"elementId": "5", "role": "AXButton", "actions": ["AXPress"], "valueWritable": true}
                ],
                "truncated": false,
                "hasUnreadableElements": true,
                "focusedWindowId": "w1",
            }))
        }
        "screenshot" => Ok(json!({
            "mimeType": "image/png",
            "data": png,
            "pixelWidth": 2,
            "pixelHeight": 2,
            "bounds": {"x": 10.0, "y": 20.0, "width": 1000.0, "height": 500.0},
            "windowId": "w1",
            "coordinateSpace": "window-points",
        })),
        "takeWindowActivity" => Ok(Value::Array(activity.lock().unwrap().clone())),
        "click" | "typeText" | "setValue" | "pressKey" | "invoke" | "mouseMove" | "drag"
        | "scroll" | "paste" | "show" | "activate" | "selectText" => {
            Ok(json!({"dispatched": true, "foregroundChanged": false}))
        }
        "performAction" => Ok(json!({"dispatched": true})),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    }
}

fn window_value() -> Value {
    serde_json::from_str(WINDOW).unwrap()
}

fn scripted_activity<F>(
    base: F,
    batches: Vec<Vec<Value>>,
) -> impl Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static
where
    F: Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static,
{
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(batches)));
    move |method, params| {
        if method == "takeWindowActivity" {
            return Ok(Value::Array(
                queue.lock().unwrap().pop_front().unwrap_or_default(),
            ));
        }
        base(method, params)
    }
}

fn activity_row(window: &str) -> Value {
    json!({
        "appHandle": "h1",
        "windowId": window,
        "source": "external-input",
    })
}

fn observe_request<'a>(query: Option<&'a str>, screenshot: bool) -> ObserveRequest<'a> {
    ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query,
        show_diff: false,
        include_menus: false,
        screenshot,
        max_elements: Some(100),
        authorized_app_id: None,
        preview: false,
    }
}

fn observe_scope_request<'a>(app: &'a str, window: &'a str) -> ObserveRequest<'a> {
    ObserveRequest {
        app: Some(app),
        window: Some(window),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: None,
        preview: false,
    }
}

fn click_target(target: &str) -> AppAction {
    AppAction::Click {
        target: Some(target.to_owned()),
        x: None,
        y: None,
        relative: false,
        button: AppMouseButton::Left,
        count: 1,
        modifiers: Vec::new(),
    }
}

#[tokio::test]
async fn a_preview_only_observe_keeps_the_model_picture_empty() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();

    let output = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            preview: true,
            authorized_app_id: Some("com.apple.notes"),
            ..observe_request(None, false)
        },
    )
    .await
    .unwrap();
    assert!(output.picture.is_none());
    let preview = output.preview.expect("a preview-only capture");
    assert_eq!(preview.window_id, "w1");
    assert_eq!(preview.app_name, "Notes");
    assert_eq!(preview.window_title.as_deref(), Some("Doc"));
    assert!(preview.picture.width <= 640 && preview.picture.height <= 640);
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "screenshot")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_failed_model_screenshot_never_causes_a_second_preview_capture() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let base = base_handler(Arc::clone(&windows), Arc::clone(&activity));
    let helper = FakeHelper::start(move |method, params| {
        if method == "screenshot" {
            return Err((
                "NATIVE_OPERATION".to_owned(),
                "the window could not be captured".to_owned(),
            ));
        }
        base(method, params)
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();

    let output = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            preview: true,
            authorized_app_id: Some("com.apple.notes"),
            ..observe_request(None, true)
        },
    )
    .await
    .unwrap();
    assert!(
        output.text.contains("Screenshot failed:"),
        "{}",
        output.text
    );
    assert!(output.picture.is_none());
    assert!(output.preview.is_none());
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "screenshot")
            .count(),
        1,
        "a failed model capture is not retried for a preview"
    );
}

#[tokio::test]
async fn waits_user_activity_and_action_errors_never_capture_a_preview() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(scripted_activity(
        base_handler(Arc::clone(&windows), Arc::clone(&activity)),
        vec![vec![], vec![], vec![activity_row("w1")]],
    ))
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();

    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        Some("com.apple.notes"),
        false,
        true,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e9"),
        Some("com.apple.notes"),
        false,
        true,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_SNAPSHOT");
    let waited = perform_action(
        &connection,
        &mut state,
        &config,
        None,
        None,
        &AppAction::Wait { ms: 1 },
        Some("com.apple.notes"),
        false,
        true,
    )
    .await
    .unwrap();
    assert!(waited.preview.is_none());
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "screenshot"),
        "neither USER_ACTIVE nor another error captures pixels"
    );
}

#[test]
fn closing_a_window_forgets_its_preview_throttle_and_title() {
    let mut state = BotAppState::default();
    update_window_maps(
        &mut state,
        "app-1",
        &[WindowInfo {
            id: "w1".to_owned(),
            title: "Doc".to_owned(),
            bounds: Bounds {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            on_screen: true,
            on_current_space: Some(true),
            cache_only: false,
        }],
        None,
        true,
    );
    assert!(state.begin_preview("w1", std::time::Instant::now()));
    assert_eq!(state.window_titles.get("w1"), Some(&Some("Doc".to_owned())));

    update_window_maps(&mut state, "app-1", &[], None, true);
    assert!(!state.windows.contains_key("w1"));
    assert!(!state.preview_attempts.contains_key("w1"));
    assert!(!state.window_titles.contains_key("w1"));
}

#[tokio::test]
async fn list_observe_and_act_round_trip_through_the_helper_protocol() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let handler = base_handler(Arc::clone(&windows), Arc::clone(&activity));
    let helper = FakeHelper::start(handler).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let record = &records[0];
    assert_eq!(record["app"], "app-1");
    assert_eq!(record["window_id"], "w1");
    assert_eq!(record["id"], "w1");
    assert_eq!(record["title"], "Doc");
    assert_eq!(record["app_name"], "Notes");
    assert_eq!(record["bundle_id"], "com.apple.Notes");
    assert_eq!(record["pid"], Value::Null);
    assert_eq!(record["accessible"], true);
    assert_eq!(record["is_on_screen"], true);

    let output = observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, true),
    )
    .await
    .unwrap();
    let text = output.text;
    let picture = output.picture;
    assert!(
        text.contains("app: app-1 (Notes)  window: w1  snapshot: obs-1"),
        "{text}"
    );
    assert!(text.contains("- @obs-1:e0 AXWindow \"Doc\""), "{text}");
    assert!(text.contains("- @obs-1:e4 AXButton \"Save\""), "{text}");
    assert!(text.contains("[One child could not be read.]"), "{text}");
    assert!(text.contains("Screenshot: window w1 (2x2 image of 1000x500 native units"));
    let picture = picture.expect("same-call screenshot");
    assert!(picture.width <= 1280 && picture.height <= 1280);
    assert!(picture.bytes.starts_with(&[0xFF, 0xD8]), "JPEG encoded");
    // Absolute model pixels refer to the delivered JPEG; relative uses
    // thousandths of the native window size.
    assert_eq!(
        state.coordinates.convert("h1", "w1", 1, 1, false).unwrap(),
        (500.0, 250.0)
    );
    assert_eq!(
        state
            .coordinates
            .convert("h1", "w1", 500, 500, true)
            .unwrap(),
        (500.0, 250.0)
    );

    assert_eq!(
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap()
        .text,
        "done"
    );
    assert_eq!(
        perform_action(
            &connection,
            &mut state,
            &config,
            None,
            Some("w1"),
            &AppAction::Click {
                target: None,
                x: Some(1),
                y: Some(1),
                relative: false,
                button: AppMouseButton::Left,
                count: 1,
                modifiers: Vec::new(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap()
        .text,
        "done"
    );
    let requests = helper.requests();
    let clicks: Vec<&Value> = requests
        .iter()
        .filter(|(method, _)| method == "click")
        .map(|(_, params)| params)
        .collect();
    assert_eq!(clicks.len(), 2);
    assert_eq!(clicks[0]["snapshotId"], "snap-1");
    assert_eq!(clicks[0]["elementId"], "4");
    assert_eq!(clicks[0]["appHandle"], "h1");
    assert_eq!(clicks[0]["windowId"], "w1");
    assert_eq!(clicks[0]["mouseButton"], "left");
    assert_eq!(clicks[0]["clickCount"], 1);
    assert_eq!(clicks[1]["windowId"], "w1");
    assert_eq!(clicks[1]["x"], 500.0);
    assert_eq!(clicks[1]["y"], 250.0);
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "takeWindowActivity")
            .count(),
        4,
        "two drains around the observation and one check before each of the two actions"
    );
    // The PNG was never sent anywhere else; only the JPEG result exists.
    let _ = picture;
}

#[tokio::test]
async fn query_filtering_keeps_ancestors_and_a_new_observation_expires_old_refs() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let output = observe(
        &connection,
        &mut state,
        &config,
        observe_request(Some("Save"), false),
    )
    .await
    .unwrap();
    let filtered = output.text;
    let picture = output.picture;
    assert!(picture.is_none());
    assert!(
        filtered.contains("@obs-1:e0 AXWindow \"Doc\""),
        "{filtered}"
    );
    assert!(
        filtered.contains("@obs-1:e4 AXButton \"Save\""),
        "{filtered}"
    );
    assert!(!filtered.contains("Cancel"), "{filtered}");
    assert!(
        filtered.contains("Filtered by query \"Save\": 1 matching line(s), 3 line(s) kept"),
        "{filtered}"
    );

    // A second observation for the same scope replaces obs-1.
    let output = observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    assert!(output.text.contains("snapshot: obs-2"), "{}", output.text);
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_SNAPSHOT");
    assert!(error.message.contains("app_observe"), "{}", error.message);
    // An element that was not in the observation is refused before the
    // helper sees it.
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-2:e99"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_SNAPSHOT");
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "click"),
        "a stale ref never reaches the helper"
    );
}

#[tokio::test]
async fn user_activity_during_or_after_observation_blocks_until_reobserved() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let handler = base_handler(windows, activity);
    // pre-observe, during-observe, action check, re-observe pre/post, action check
    let helper = FakeHelper::start(scripted_activity(
        handler,
        vec![
            vec![],
            vec![activity_row("w1")],
            vec![],
            vec![],
            vec![],
            vec![],
        ],
    ))
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    assert_eq!(state.activity.len(), 1, "activity during the read is kept");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");
    assert!(error.message.contains("window(s) w1"), "{}", error.message);
    let error = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-1:e5",
        "secret-value",
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "setValue" | "click")),
        "activity blocks input before anything reaches the helper"
    );
    // A wait does not touch the desktop and is not blocked.
    assert_eq!(
        perform_action(
            &connection,
            &mut state,
            &config,
            None,
            None,
            &AppAction::Wait { ms: 1 },
            None,
            false,
            false,
        )
        .await
        .unwrap()
        .text,
        "done"
    );
    // A new observation covers the target window's retained row.
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    assert!(state.activity.is_empty());
    assert_eq!(
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-2:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap()
        .text,
        "done"
    );
}

#[tokio::test]
async fn activity_after_observation_reaches_the_next_action_check() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let handler = base_handler(windows, activity);
    // observe pre, observe post, action check (activity arrives now), re-observe pre/post
    let helper = FakeHelper::start(scripted_activity(
        handler,
        vec![vec![], vec![], vec![activity_row("w1")], vec![], vec![]],
    ))
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "click")
    );
}

#[tokio::test]
async fn a_window_size_change_drops_the_screenshot_mapping() {
    let first = window_value();
    let mut resized = window_value();
    resized["bounds"]["width"] = json!(1200.0);
    let windows = Arc::new(Mutex::new(vec![first]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(Arc::clone(&windows), activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, true),
    )
    .await
    .unwrap();
    assert!(state.coordinates.convert("h1", "w1", 1, 1, false).is_ok());
    // The next observation reports a resize; the old absolute pixel
    // binding must not be scaled silently.
    *windows.lock().unwrap() = vec![resized];
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let error = state
        .coordinates
        .convert("h1", "w1", 1, 1, false)
        .unwrap_err();
    assert_eq!(error.code, "SCREENSHOT_REQUIRED");
    assert_eq!(
        state
            .coordinates
            .convert("h1", "w1", 500, 500, true)
            .unwrap(),
        (600.0, 250.0)
    );
}

#[tokio::test]
async fn type_secret_prefers_set_value_and_never_echoes_the_secret() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let secret = "Vault-Secret-42!";
    let handler = base_handler(windows, activity);
    let helper = FakeHelper::start(move |method, params| {
        if method == "setValue" && params.get("value").and_then(Value::as_str) == Some(secret) {
            return Err((
                "NATIVE_OPERATION".to_owned(),
                format!("native write failed for {secret}"),
            ));
        }
        handler(method, params)
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    // Element 5 is valueWritable; setValue is attempted and its error is
    // scrubbed before returning.
    let error = type_secret(&connection, &mut state, &config, "@obs-1:e5", secret, None)
        .await
        .unwrap_err();
    assert!(!error.message.contains(secret), "{}", error.message);
    assert!(error.message.contains("[redacted]"), "{}", error.message);
    // Element 4 is not valueWritable: click then typeText carries the
    // secret once and reports success without echoing it.
    type_secret(&connection, &mut state, &config, "@obs-1:e4", secret, None)
        .await
        .unwrap();
    let requests = helper.requests();
    let value_request = requests
        .iter()
        .find(|(method, _)| method == "setValue")
        .expect("setValue attempted");
    assert_eq!(value_request.1["value"], secret);
    assert_eq!(value_request.1["elementId"], "5");
    let typed = requests
        .iter()
        .find(|(method, _)| method == "typeText")
        .expect("typeText after click");
    assert_eq!(typed.1["text"], secret);
    // A stale target is refused before any secret leaves the daemon.
    let error = type_secret(&connection, &mut state, &config, "@obs-1:e9", secret, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, "STALE_SNAPSHOT");
}

#[test]
fn protected_filter_never_hides_unrelated_apps() {
    assert!(protected_app_identity("Neha", None, None, None));
    assert!(!protected_app_identity(
        "Notes",
        Some("com.apple.Notes"),
        None,
        None
    ));
}

#[test]
fn windows_opaque_runtime_ids_are_qualified_as_bounded_tokens() {
    let tree = "AX scope=window\n  - [42/-7/9] Pane \"Doc\"\n    - [42/-7/8] Button \"Save\"\n  - [One child could not be read.]";
    assert_eq!(
        qualify_tree(tree, "obs-3"),
        "AX scope=window\n  - @obs-3:e42/-7/9 Pane \"Doc\"\n    - @obs-3:e42/-7/8 Button \"Save\"\n  - [One child could not be read.]"
    );
    // Real DSH NotificationBuffer.Format output: the event name replaces
    // a row's `- ` prefix (`PropertyChanged [42/-7/9] ...`), never
    // `PropertyChanged - [42/-7/9]`.
    let diff = "PropertyChanged [42/-7/9] Button \"Save\"\nTextChanged [42/-7/8] Edit = \"draft\"\nChildRemoved (previous ID 42/-7/10)\nNo UIA notifications received.\nDiff too large. Showing the current tree instead.\n- [42/-7/9] Pane";
    assert_eq!(
        qualify_tree(diff, "obs-1"),
        "PropertyChanged @obs-1:e42/-7/9 Button \"Save\"\nTextChanged @obs-1:e42/-7/8 Edit = \"draft\"\nChildRemoved (previous ID @obs-1:e42/-7/10)\nNo UIA notifications received.\nDiff too large. Showing the current tree instead.\n- @obs-1:e42/-7/9 Pane"
    );
    // Only the leading identity is qualified; bracketed text inside a
    // title, value, or property stays literal.
    let values = "PropertyChanged [42/-7/9] Edit = \"[42/-7/8]\"\n- [42/-7/9] Button \"Open [456]\"\nChildAdded Button \"[42/-7/9]\"";
    assert_eq!(
        qualify_tree(values, "obs-1"),
        "PropertyChanged @obs-1:e42/-7/9 Edit = \"[42/-7/8]\"\n- @obs-1:e42/-7/9 Button \"Open [456]\"\nChildAdded Button \"[42/-7/9]\""
    );
    // The two bulk-children UIA notifications DSH emits keep the same
    // leading identity qualification as the other event prefixes.
    let bulk = "ChildrenBulkAdded [42/-7/9] Pane\nChildrenBulkRemoved [42/-7/8] Button";
    assert_eq!(
        qualify_tree(bulk, "obs-2"),
        "ChildrenBulkAdded @obs-2:e42/-7/9 Pane\nChildrenBulkRemoved @obs-2:e42/-7/8 Button"
    );
    // A malformed or oversized id stays untouched and is refused later.
    assert_eq!(
        qualify_tree("- [42/-7/9 stray] Button", "obs-1"),
        "- [42/-7/9 stray] Button"
    );
    assert!(!valid_element_id(&"a".repeat(MAX_ELEMENT_ID_BYTES + 1)));
    assert!(!valid_element_id("42:7"));
    assert!(!valid_element_id(""));
    assert!(valid_element_id("42/-7/9"));
    assert!(valid_runtime_id("42/-7/9"));
    assert!(valid_runtime_id("0"));
    assert!(!valid_runtime_id("AXPress"));
    assert!(!valid_runtime_id("42/-7/9 stray"));
}

#[tokio::test]
async fn windows_observe_and_act_keep_their_window_scope_and_opaque_element_ids() {
    use super::super::test_support::FakeHelper;

    let windows = json!([
        {
            "windowId": "w-cache",
            "title": "Hidden",
            "bounds": {"x": 0.0, "y": 0.0, "width": 10.0, "height": 10.0},
            "isOnScreen": true,
            "onCurrentSpace": null,
            "cacheOnly": true,
        },
        {
            "windowId": "w1",
            "title": "Doc",
            "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
            "isOnScreen": true,
            "onCurrentSpace": null,
        },
        {
            "windowId": "w2",
            "title": "Other",
            "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
            "isOnScreen": false,
            "onCurrentSpace": null,
        }
    ]);
    let listed = windows.clone();
    let helper = FakeHelper::start(move |method, params| match method {
        "listApps" => Ok(json!([{
            "id": "app-id-1",
            "name": "Notes",
            "identity": "C:\\Program Files\\Notes\\Notes.exe",
            "isRunning": true,
        }])),
        "getApp" => Ok(json!({
            "appHandle": "h1",
            "name": "Notes",
            "bundleId": "notes.exe",
            "running": true,
        })),
        "listWindows" => Ok(listed.clone()),
        "getState" => {
            if params.get("windowId").and_then(Value::as_str) != Some("w1") {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    "Windows getState requires the selected windowId".to_owned(),
                ));
            }
            Ok(json!({
                "appHandle": "h1",
                "windowId": "w1",
                "focusedWindowId": "w1",
                "snapshotId": "snap-win",
                "tree": "AX scope=window\n  - [42/-7/9] Pane \"Doc\"\n    - [42/-7/8] Button \"Save\"",
                "windows": [listed[1], listed[2]],
                "truncated": false,
                "hasUnreadableElements": false,
            }))
        }
        "takeWindowActivity" => Ok(json!([])),
        "click" => {
            if params.get("windowId").and_then(Value::as_str) != Some("w1")
                || !matches!(
                    params.get("elementId").and_then(Value::as_str),
                    Some("42/-7/9" | "42/-7/8")
                )
            {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    "Windows element click needs the window and opaque RuntimeId".to_owned(),
                ));
            }
            Ok(json!({"dispatched": true}))
        }
        "typeText" | "pressKey" => {
            if params.get("windowId").and_then(Value::as_str) != Some("w1") {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    "Windows input requires the selected windowId".to_owned(),
                ));
            }
            Ok(json!({"dispatched": true}))
        }
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let listed_ids: Vec<&str> = records
        .iter()
        .filter_map(|record| record["window_id"].as_str())
        .collect();
    assert_eq!(listed_ids, ["w1", "w2"], "cache-only windows stay private");
    assert_eq!(state.windows.get("w-cache"), None);

    let output = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            app: Some("app-1"),
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        },
    )
    .await
    .unwrap();
    let text = output.text;
    let picture = output.picture;
    assert!(picture.is_none());
    assert!(text.contains("window: w1"), "{text}");
    assert!(text.contains("Windows needs a window scope"), "{text}");
    assert!(text.contains("@obs-1:e42/-7/9"), "{text}");
    assert!(!text.contains("w-cache"), "{text}");
    assert!(!text.contains("w2"), "{text}");

    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &click_target("@obs-1:e42/-7/9"),
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Type {
            target: None,
            text: "hello".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Key {
            key: "s".to_owned(),
            modifiers: vec![AppModifier::Control],
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Paste {
            target: None,
            text: "line one\nline two".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    let secret = "Vault-Window-Secret!";
    type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-1:e42/-7/8",
        secret,
        None,
    )
    .await
    .unwrap();
    // An opaque malformed reference is refused before reaching the helper.
    let invalid = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &click_target("@obs-1:e42/-7/9]"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(invalid.code, "INVALID_ARGUMENT", "{}", invalid.message);
    assert!(
        invalid.message.contains("@obs-N:e<id>"),
        "{}",
        invalid.message
    );

    let requests = helper.requests();
    for (method, params) in &requests {
        if matches!(
            method.as_str(),
            "getState" | "typeText" | "pressKey" | "click"
        ) {
            assert_eq!(
                params["windowId"], "w1",
                "{method} must carry the Windows window scope: {params}"
            );
        }
    }
    let clicks: Vec<&Value> = requests
        .iter()
        .filter(|(method, _)| method == "click")
        .map(|(_, params)| params)
        .collect();
    assert_eq!(
        clicks.len(),
        2,
        "one explicit click and one from type_secret"
    );
    assert_eq!(clicks[0]["elementId"], "42/-7/9");
    assert_eq!(clicks[0]["snapshotId"], "snap-win");
    assert_eq!(clicks[1]["elementId"], "42/-7/8");
    assert!(
        requests.iter().any(|(method, params)| method == "typeText"
            && params["text"] == "hello"
            && params["windowId"] == "w1"),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|(method, params)| method == "typeText"
            && params["text"] == secret
            && params["windowId"] == "w1"),
        "{requests:?}"
    );
    assert!(requests.iter().any(|(method, params)| method == "pressKey"
        && params["key"] == "s"
        && params["windowId"] == "w1"));
    assert!(
        requests.iter().any(|(method, params)| method == "typeText"
            && params["text"] == "line one\rline two"
            && params["windowId"] == "w1"),
        "Windows paste covers newlines with carriage returns: {requests:?}"
    );
}

#[tokio::test]
async fn windows_observe_and_act_without_a_targetable_window_explain_the_window_requirement() {
    use super::super::test_support::FakeHelper;

    let helper = FakeHelper::start(|method, _params| match method {
        "listApps" => Ok(json!([{
            "id": "app-id-1",
            "name": "Notes",
            "identity": "C:\\Program Files\\Notes\\Notes.exe",
            "isRunning": true,
        }])),
        "getApp" => Ok(json!({
            "appHandle": "h1",
            "name": "Notes",
            "bundleId": "notes.exe",
            "running": true,
        })),
        "listWindows" => Ok(json!([])),
        "takeWindowActivity" => Ok(json!([])),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let error = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            app: Some("app-1"),
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "WINDOW_UNAVAILABLE");
    assert!(
        error.message.contains("needs a window"),
        "{}",
        error.message
    );
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Type {
            target: None,
            text: "hello".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "WINDOW_UNAVAILABLE");
    assert!(error.message.contains("need a window"), "{}", error.message);
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "getState"),
        "no windowless getState reaches the Windows helper"
    );
}

#[tokio::test]
async fn macos_keyboard_requests_never_carry_window_id_and_targets_focus_first() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::MacOs;
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();

    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Type {
            target: Some("@obs-1:e4".to_owned()),
            text: "hello".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Type {
            target: None,
            text: "world".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Key {
            key: "s".to_owned(),
            modifiers: vec![AppModifier::Command],
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Paste {
            target: Some("@obs-1:e5".to_owned()),
            text: "pasted".to_owned(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Scroll {
            target: Some("@obs-1:e4".to_owned()),
            x: None,
            y: None,
            relative: false,
            delta_x: 0,
            delta_y: 2,
        },
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "UNSUPPORTED", "{}", error.message);

    let requests = helper.requests();
    for method in ["typeText", "pressKey", "paste"] {
        let matching: Vec<&Value> = requests
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params)
            .collect();
        assert!(!matching.is_empty(), "{method} was sent");
        for params in matching {
            assert!(
                params.get("windowId").is_none(),
                "macOS {method} must omit windowId: {params}"
            );
        }
    }
    let clicks: Vec<&Value> = requests
        .iter()
        .filter(|(name, _)| name == "click")
        .map(|(_, params)| params)
        .collect();
    assert_eq!(clicks.len(), 2, "type and paste each focus their target");
    assert_eq!(clicks[0]["elementId"], "4");
    assert_eq!(clicks[1]["elementId"], "5");
    assert!(requests.iter().any(|(method, params)| method == "typeText"
        && params["text"] == "hello"
        && params["appHandle"] == "h1"));
    fetch_paste_check(&requests);
}

fn fetch_paste_check(requests: &[(String, Value)]) {
    let paste = requests
        .iter()
        .find(|(method, _)| method == "paste")
        .expect("paste was sent");
    assert_eq!(paste.1["text"], "pasted");
    assert_eq!(paste.1["appHandle"], "h1");
}

#[tokio::test]
async fn app_windows_query_matches_app_name_window_id_and_title() {
    let windows = Arc::new(Mutex::new(Vec::new()));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let handler = base_handler(windows, activity);
    let helper = FakeHelper::start(move |method, params| match method {
        "listApps" => Ok(json!([
            {"id": "app-id-1", "name": "Notes", "identity": "/Applications/Notes.app", "isRunning": true},
            {"id": "app-id-2", "name": "Terminal", "identity": "/Applications/Terminal.app", "isRunning": true},
        ])),
        "getApp" => match params["selector"].as_str() {
            Some("app-id-1") => Ok(json!({"appHandle": "h1", "name": "Notes", "bundleId": "com.apple.Notes", "running": true})),
            Some("app-id-2") => Ok(json!({"appHandle": "h2", "name": "Terminal", "bundleId": "com.apple.Terminal", "running": true})),
            _ => Err(("UNSUPPORTED".to_owned(), "unknown selector".to_owned())),
        },
        "listWindows" => match params["appHandle"].as_str() {
            Some("h1") => Ok(json!([{
                "windowId": "w1", "appName": "Notes", "title": "Doc",
                "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                "isOnScreen": true, "onCurrentSpace": true,
            }])),
            Some("h2") => Ok(json!([{
                "windowId": "w2", "appName": "Terminal", "title": "Shell",
                "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                "isOnScreen": true, "onCurrentSpace": true,
            }])),
            _ => Err(("UNSUPPORTED".to_owned(), "unknown handle".to_owned())),
        },
        _ => handler(method, params),
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    for (query, expected) in [
        ("notes", "w1"),
        ("terminal", "w2"),
        ("w2", "w2"),
        ("shell", "w2"),
        ("doc", "w1"),
    ] {
        let records = list_windows(&connection, &mut state, &config, Some(query))
            .await
            .unwrap();
        assert_eq!(records.len(), 1, "query {query:?}: {records:?}");
        assert_eq!(records[0]["window_id"], expected, "query {query:?}");
    }
    let requests = helper.requests();
    let get_apps: Vec<&Value> = requests
        .iter()
        .filter(|(method, _)| method == "getApp")
        .map(|(_, params)| params)
        .collect();
    assert!(
        get_apps
            .iter()
            .any(|params| params["selector"] == "app-id-1")
            && get_apps
                .iter()
                .any(|params| params["selector"] == "app-id-2"),
        "window-title queries still acquire every targetable app's windows"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "listApps")
            .count(),
        5,
        "the app inventory is read once per call"
    );
}

#[tokio::test]
async fn target_observation_consumes_its_own_activity_and_preserves_other_windows() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let handler = base_handler(windows, activity);
    // pre-observe has rows for both windows, during-observe has none, action checks have none
    let helper = FakeHelper::start(scripted_activity(
        handler,
        vec![
            vec![activity_row("w1"), activity_row("w2")],
            vec![],
            vec![],
            vec![],
        ],
    ))
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let queued: Vec<&str> = state
        .activity
        .keys()
        .filter(|(handle, _)| handle == "h1")
        .filter_map(|(_, window)| match window {
            ActivityWindow::Id(window) => Some(window.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        queued,
        vec!["w2"],
        "the observed window's old row is consumed while another window's row is kept"
    );
    assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());
    assert!(ensure_no_activity(&state, "h1", Some("w1")).is_ok());
    assert_eq!(
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap()
        .text,
        "done"
    );
    let queued: Vec<&str> = state
        .activity
        .keys()
        .filter(|(handle, _)| handle == "h1")
        .filter_map(|(_, window)| match window {
            ActivityWindow::Id(window) => Some(window.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        queued,
        vec!["w2"],
        "acting on w1 never throws away w2's activity"
    );
}

#[tokio::test]
async fn a_multi_app_batch_trailing_observe_follows_its_step_target() {
    let w1 = json!({
        "windowId": "w1", "appName": "Notes", "title": "Doc",
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "isOnScreen": true, "onCurrentSpace": true,
    });
    let w2 = json!({
        "windowId": "w2", "appName": "Terminal", "title": "Shell",
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "isOnScreen": true, "onCurrentSpace": true,
    });
    let w1_clone = w1.clone();
    let w2_clone = w2.clone();
    let helper = FakeHelper::start(move |method, params| match method {
        "listApps" => Ok(json!([
            {"id": "app-id-1", "name": "Notes", "identity": "/Applications/Notes.app", "isRunning": true},
            {"id": "app-id-2", "name": "Terminal", "identity": "/Applications/Terminal.app", "isRunning": true},
        ])),
        "getApp" => match params["selector"].as_str() {
            Some("app-id-1") => Ok(json!({"appHandle": "h1", "name": "Notes", "bundleId": "com.apple.Notes", "running": true})),
            Some("app-id-2") => Ok(json!({"appHandle": "h2", "name": "Terminal", "bundleId": "com.apple.Terminal", "running": true})),
            _ => Err(("UNSUPPORTED".to_owned(), "unknown selector".to_owned())),
        },
        "listWindows" => match params["appHandle"].as_str() {
            Some("h1") => Ok(json!([w1_clone])),
            Some("h2") => Ok(json!([w2_clone])),
            _ => Err(("UNSUPPORTED".to_owned(), "unknown handle".to_owned())),
        },
        "getState" => {
            let app = params["appHandle"].as_str().unwrap_or_default();
            let (window, snapshot, title) = if app == "h1" {
                (w1.clone(), "snap-notes", "Notes")
            } else {
                (w2.clone(), "snap-terminal", "Terminal")
            };
            Ok(json!({
                "appHandle": app,
                "windowId": params.get("windowId").cloned().unwrap_or(Value::Null),
                "snapshotId": snapshot,
                "tree": format!("AX scope=window\n  - [0] AXWindow \"{title}\"\n    - [4] AXButton \"Save\""),
                "windows": [window],
                "elements": [
                    {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                    {"elementId": "4", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false},
                ],
                "truncated": false,
                "hasUnreadableElements": false,
            }))
        }
        "takeWindowActivity" => Ok(json!([])),
        "click" => Ok(json!({"dispatched": true})),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_scope_request("app-1", "w1"),
    )
    .await
    .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_scope_request("app-2", "w2"),
    )
    .await
    .unwrap();
    assert_eq!(state.latest_app.as_deref(), Some("app-2"));
    // The batch names no top-level app/window; its click targets obs-1
    // from Notes while the newest observation is Terminal.
    perform_action(
        &connection,
        &mut state,
        &config,
        None,
        None,
        &click_target("@obs-1:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap();
    let trailing = || ObserveRequest {
        app: None,
        window: None,
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: None,
        preview: false,
    };
    let output = observe(&connection, &mut state, &config, trailing())
        .await
        .unwrap();
    let first = output.text;
    assert!(
        first.contains("app: app-1") && first.contains("AXWindow \"Notes\""),
        "the trailing observation follows the step target: {first}"
    );
    // The reverse direction: a target from Terminal wins over Notes.
    perform_action(
        &connection,
        &mut state,
        &config,
        None,
        None,
        &click_target("@obs-2:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap();
    let output = observe(&connection, &mut state, &config, trailing())
        .await
        .unwrap();
    let second = output.text;
    assert!(
        second.contains("app: app-2") && second.contains("AXWindow \"Terminal\""),
        "the trailing observation follows the target's own app: {second}"
    );
}

#[tokio::test]
async fn bare_app_windows_does_not_unlock_relative_coordinates() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &AppAction::Click {
            target: None,
            x: Some(500),
            y: Some(500),
            relative: true,
            button: AppMouseButton::Left,
            count: 1,
            modifiers: Vec::new(),
        },
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.code, "STALE_SNAPSHOT",
        "relative coordinates need app_observe first: {}",
        error.message
    );
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "click"),
        "no coordinate click reached the helper"
    );
}

#[tokio::test]
async fn a_trailing_observe_without_app_or_window_uses_the_latest_observation() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let output = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            app: None,
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        },
    )
    .await
    .unwrap();
    let text = output.text;
    assert!(text.contains("app: app-1"), "{text}");
    assert!(text.contains("window: w1"), "{text}");
    assert!(text.contains("snapshot: obs-2"), "{text}");
}

#[tokio::test]
async fn list_windows_reports_canonical_ids_and_skips_credential_apps() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let base = base_handler(Arc::clone(&windows), Arc::clone(&activity));
    let helper = FakeHelper::start(move |method, params| {
        if method == "listApps" {
            return Ok(json!([
                {
                    "id": "app-id-1",
                    "name": "Notes",
                    "identity": "/Applications/Notes.app",
                    "isRunning": true,
                },
                {
                    "id": "app-id-2",
                    "name": "1Password",
                    "bundleId": "com.1password.1password",
                    "identity": "/Applications/1Password.app",
                    "isRunning": true,
                },
                {
                    "id": "app-id-3",
                    "name": "Vault",
                    "bundleId": "com.bitwarden.desktop",
                    "isRunning": true,
                }
            ]));
        }
        if method == "getApp" && params["selector"] != "app-id-1" {
            panic!("a protected application must never be opened: {params}");
        }
        base(method, params)
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1, "only Notes is listed: {records:?}");
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(records[0]["app_name"], "Notes");
    assert_eq!(records[0]["canonical_app_id"], "com.apple.notes");
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, params)| method == "getApp" && params["selector"] != "app-id-1"),
        "a protected application is skipped before any handle is opened"
    );
}

#[tokio::test]
async fn the_space_authorized_identity_and_foreground_consent_are_rechecked_before_native_calls() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let authorized_observe = |authorized: Option<&'static str>| ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: authorized,
        preview: false,
    };
    let states_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "getState")
        .count();
    let error = observe(
        &connection,
        &mut state,
        &config,
        authorized_observe(Some("name:other")),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert!(
        !error.fatal,
        "an authorization mismatch leaves the connection usable"
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getState")
            .count(),
        states_before,
        "a mismatched observation never reads the UI"
    );
    observe(
        &connection,
        &mut state,
        &config,
        authorized_observe(Some("com.apple.notes")),
    )
    .await
    .unwrap();

    let clicks_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "click")
        .count();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-2:e4"),
        Some("name:other"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "click")
            .count(),
        clicks_before,
        "a mismatched action never clicks"
    );
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-2:e4"),
        Some("com.apple.notes"),
        false,
        false,
    )
    .await
    .unwrap();

    let secret = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-2:e5",
        "secret-value",
        Some("name:other"),
    )
    .await
    .unwrap_err();
    assert_eq!(secret.code, APP_NOT_AUTHORIZED_CODE);
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, params)| method == "setValue" && params["value"] == "secret-value"),
        "a mismatched secret never reaches the helper"
    );
    type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-2:e5",
        "secret-value",
        Some("com.apple.notes"),
    )
    .await
    .unwrap();

    let activates_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "activate")
        .count();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Activate,
        Some("com.apple.notes"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, FOREGROUND_NOT_ALLOWED_CODE);
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "activate")
            .count(),
        activates_before,
        "a refused foreground activation never reaches the helper"
    );
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Activate,
        Some("com.apple.notes"),
        true,
        false,
    )
    .await
    .unwrap();
    // An older Space sends no authorization field: activation stays
    // allowed exactly as before.
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Activate,
        None,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "activate")
            .count(),
        activates_before + 2
    );
}

#[tokio::test]
async fn a_handle_that_now_resolves_to_another_application_is_refused() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    // 0: the original Notes identity; 1: the same handle now names another
    // app; 2: the selector resolves to a replacement handle; 3: the handle
    // now names a credential app.
    let drift = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let handler_drift = drift.clone();
    let helper = FakeHelper::start(move |method, params| {
        if method == "getApp" {
            match handler_drift.load(std::sync::atomic::Ordering::SeqCst) {
                1 => {
                    return Ok(json!({
                        "appHandle": "h1",
                        "name": "Other",
                        "bundleId": "com.example.other",
                        "running": true,
                    }));
                }
                2 => {
                    return Ok(json!({
                        "appHandle": "h2",
                        "name": "Notes",
                        "bundleId": "com.apple.Notes",
                        "running": true,
                    }));
                }
                3 => {
                    return Ok(json!({
                        "appHandle": "h1",
                        "name": "1Password",
                        "bundleId": "com.1password.1password",
                        "running": true,
                    }));
                }
                _ => {}
            }
        }
        base_handler(windows.clone(), activity.clone())(method, params)
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    let authorized = || ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some("com.apple.notes"),
        preview: false,
    };
    let states_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "getState")
        .count();

    drift.store(1, std::sync::atomic::Ordering::SeqCst);
    let error = observe(&connection, &mut state, &config, authorized())
        .await
        .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert!(!error.fatal, "identity drift leaves the connection usable");

    drift.store(2, std::sync::atomic::Ordering::SeqCst);
    let error = observe(&connection, &mut state, &config, authorized())
        .await
        .unwrap_err();
    assert_eq!(
        error.code, "STALE_APP",
        "a replaced native handle must be observed again"
    );

    drift.store(3, std::sync::atomic::Ordering::SeqCst);
    let error = observe(&connection, &mut state, &config, authorized())
        .await
        .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");

    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getState")
            .count(),
        states_before,
        "identity drift is refused before the helper reads the UI"
    );
}

#[tokio::test]
async fn protected_credential_targets_are_refused_before_reading_or_acting() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    state.app_refs.insert("app-1".to_owned(), "h1".to_owned());
    state
        .app_names
        .insert("app-1".to_owned(), "1Password".to_owned());
    state.app_identities.insert(
        "app-1".to_owned(),
        AppIdentity {
            canonical_app_id: "com.1password.1password".to_owned(),
            bundle_id: Some("com.1password.1password".to_owned()),
            executable: None,
        },
    );
    state.insert_observation(
        "obs-1".to_owned(),
        Observation {
            app_ref: "app-1".to_owned(),
            app_handle: "h1".to_owned(),
            window_id: Some("w1".to_owned()),
            snapshot_id: "snap-1".to_owned(),
            elements: HashMap::from([(
                "4".to_owned(),
                ElementInfo {
                    value_writable: Some(true),
                },
            )]),
            complete_elements: true,
            last_used: 0,
        },
    );
    let observe_request = ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: true,
        max_elements: Some(100),
        authorized_app_id: None,
        preview: false,
    };
    let error = observe(&connection, &mut state, &config, observe_request)
        .await
        .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    assert_eq!(error.message, PROTECTED_APP_REFUSAL);
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    let error = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-1:e4",
        "secret-value",
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        None,
        &AppAction::Activate,
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    assert!(
        !helper.requests().iter().any(|(method, _)| matches!(
            method.as_str(),
            "getState" | "screenshot" | "click" | "typeText" | "setValue" | "activate"
        )),
        "a protected application never reaches its UI or input path"
    );
}

#[tokio::test]
async fn preview_after_action_reuses_resolved_scope_without_duplicate_list_windows() {
    let windows = Arc::new(Mutex::new(vec![
        serde_json::from_str::<Value>(WINDOW).unwrap(),
    ]));
    let activity = Arc::new(Mutex::new(Vec::<Value>::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let config = ClientConfig::platform();
    let connection = helper.connect().await;
    let mut state = BotAppState::default();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    // Clear cached windows so resolving a Windows app-scoped Key action
    // performs one `listWindows` RPC to discover the preferred window.
    state.windows.clear();
    let windows_config = ClientConfig {
        platform: Platform::Windows,
        ..ClientConfig::platform()
    };
    let list_windows_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "listWindows")
        .count();

    let output = perform_action(
        &connection,
        &mut state,
        &windows_config,
        Some("app-1"),
        None,
        &AppAction::Key {
            key: "Return".to_owned(),
            modifiers: Vec::new(),
        },
        Some("com.apple.notes"),
        false,
        true,
    )
    .await
    .unwrap();
    assert_eq!(output.text, "done");
    assert!(
        output.preview.is_some(),
        "preview still captures the resolved window"
    );
    let list_windows_after = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "listWindows")
        .count();
    assert_eq!(
        list_windows_after - list_windows_before,
        1,
        "preview must reuse the action's resolved scope instead of issuing a second listWindows RPC"
    );
}
