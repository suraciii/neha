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

const WINDOWS_EDGE_EXE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
const WINDOWS_TREE: &str =
    "AX scope=window\n  - [42/-7/9] Pane \"Doc\"\n    - [42/-7/8] Button \"Save\"";

fn windows_window(id: &str, title: &str) -> Value {
    json!({
        "windowId": id,
        "title": title,
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "isOnScreen": true,
        "onCurrentSpace": null,
    })
}

fn windows_activity_row(handle: &str, window: &str) -> Value {
    json!({
        "appHandle": handle,
        "windowId": window,
        "source": "external-input",
    })
}

#[derive(Default)]
struct WindowsFakeState {
    apps: Vec<Value>,
    names: HashMap<String, String>,
    authorizations: HashMap<String, Value>,
    windows: HashMap<String, Vec<Value>>,
    handles: HashMap<String, String>,
    next_handle: u64,
    snapshots: u64,
    activity: std::collections::VecDeque<Vec<Value>>,
    failures: HashMap<String, std::collections::VecDeque<(String, String)>>,
}

impl WindowsFakeState {
    fn handle_selector(&self, handle: &str) -> Result<String, (String, String)> {
        self.handles.get(handle).cloned().ok_or_else(|| {
            (
                "STALE_APP".to_owned(),
                "Select the application again on this connection".to_owned(),
            )
        })
    }

    fn validate_window(&self, selector: &str, window_id: &str) -> Result<(), (String, String)> {
        if self
            .windows
            .get(selector)
            .is_some_and(|windows| windows.iter().any(|window| window["windowId"] == window_id))
        {
            Ok(())
        } else {
            Err((
                "WINDOW_CHANGED".to_owned(),
                format!("window {window_id} is no longer open"),
            ))
        }
    }
}

/// A fake matching the Windows helper's real wire semantics: `listApps` rows
/// carry only an AUMID id and a null identity, every `getApp` mints a fresh
/// handle, `getApp` carries `authorization.attributes`, and operations reject
/// handles the connection never issued.
#[derive(Clone, Default)]
struct WindowsFake {
    state: Arc<Mutex<WindowsFakeState>>,
}

impl WindowsFake {
    fn new() -> Self {
        Self::default()
    }

    fn app(&self, row: Value, name: &str, aumids: &[&str], executables: &[&str]) {
        let mut state = self.state.lock().unwrap();
        let selector = row
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                row.get("pid")
                    .and_then(Value::as_u64)
                    .map(|pid| pid.to_string())
            })
            .expect("a Windows app row needs an id or pid");
        state.apps.push(row);
        state.names.insert(selector.clone(), name.to_owned());
        state.authorizations.insert(
            selector,
            json!({
                "id": format!("auth:{name}"),
                "name": name,
                "iconPath": "shell:AppsFolder\\icon",
                "attributes": {
                    "windows.aumid": aumids,
                    "windows.executablePath": executables,
                },
            }),
        );
    }

    fn windows(&self, selector: &str, windows: Vec<Value>) {
        self.state
            .lock()
            .unwrap()
            .windows
            .insert(selector.to_owned(), windows);
    }

    fn queue_activity(&self, rows: Vec<Value>) {
        self.state.lock().unwrap().activity.push_back(rows);
    }

    fn fail_once(&self, method: &str, code: &str) {
        self.state
            .lock()
            .unwrap()
            .failures
            .entry(method.to_owned())
            .or_default()
            .push_back((code.to_owned(), format!("injected {code}")));
    }

    async fn start(&self) -> FakeHelper {
        let state = Arc::clone(&self.state);
        FakeHelper::start(move |method, params| windows_fake_response(&state, method, params)).await
    }
}

fn windows_fake_response(
    state: &Mutex<WindowsFakeState>,
    method: &str,
    params: &Value,
) -> Result<Value, (String, String)> {
    let mut state = state.lock().unwrap();
    if let Some(failure) = state
        .failures
        .get_mut(method)
        .and_then(std::collections::VecDeque::pop_front)
    {
        return Err(failure);
    }
    match method {
        "listApps" => Ok(Value::Array(state.apps.clone())),
        "getApp" => {
            let selector = params
                .get("selector")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        "INVALID_ARGUMENT".to_owned(),
                        "selector is required".to_owned(),
                    )
                })?
                .to_owned();
            let Some(name) = state.names.get(&selector).cloned() else {
                return Err((
                    "APP_NOT_FOUND".to_owned(),
                    format!("unknown selector {selector:?}"),
                ));
            };
            let authorization = state
                .authorizations
                .get(&selector)
                .cloned()
                .unwrap_or(Value::Null);
            state.next_handle += 1;
            let handle = format!("win-h-{}", state.next_handle);
            state.handles.insert(handle.clone(), selector);
            Ok(json!({
                "appHandle": handle,
                "name": name,
                "running": true,
                "authorization": authorization,
            }))
        }
        "listWindows" => {
            let handle = params
                .get("appHandle")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        "INVALID_ARGUMENT".to_owned(),
                        "appHandle is required".to_owned(),
                    )
                })?;
            let selector = state.handle_selector(handle)?;
            Ok(Value::Array(
                state.windows.get(&selector).cloned().unwrap_or_default(),
            ))
        }
        "getState" => {
            let handle = params
                .get("appHandle")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        "INVALID_ARGUMENT".to_owned(),
                        "appHandle is required".to_owned(),
                    )
                })?;
            let selector = state.handle_selector(handle)?;
            let Some(window_id) = params.get("windowId").and_then(Value::as_str) else {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    "Windows getState requires the selected windowId".to_owned(),
                ));
            };
            state.validate_window(&selector, window_id)?;
            let windows = state.windows.get(&selector).cloned().unwrap_or_default();
            let visible: Vec<Value> = windows
                .iter()
                .filter(|window| window.get("cacheOnly").and_then(Value::as_bool) != Some(true))
                .cloned()
                .collect();
            state.snapshots += 1;
            Ok(json!({
                "appHandle": handle,
                "windowId": window_id,
                "focusedWindowId": window_id,
                "snapshotId": format!("snap-win-{}", state.snapshots),
                "tree": WINDOWS_TREE,
                "windows": visible,
                "elements": [
                    {"elementId": "42/-7/9", "role": "Pane", "valueWritable": false},
                    {"elementId": "42/-7/8", "role": "Button", "valueWritable": false},
                    {"elementId": "42/-7/7", "role": "Edit", "valueWritable": true},
                ],
                "truncated": false,
                "hasUnreadableElements": false,
            }))
        }
        "takeWindowActivity" => Ok(Value::Array(state.activity.pop_front().unwrap_or_default())),
        "click" | "typeText" | "pressKey" | "setValue" | "selectText" | "performAction"
        | "invoke" | "mouseMove" | "drag" | "scroll" | "paste" | "show" | "activate" => {
            let handle = params
                .get("appHandle")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        "INVALID_ARGUMENT".to_owned(),
                        "appHandle is required".to_owned(),
                    )
                })?;
            let selector = state.handle_selector(handle)?;
            let window_id = params.get("windowId").and_then(Value::as_str);
            if let Some(window_id) = window_id {
                state.validate_window(&selector, window_id)?;
            } else if matches!(
                method,
                "click" | "typeText" | "pressKey" | "drag" | "scroll"
            ) {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    format!("Windows {method} requires the selected windowId"),
                ));
            }
            if let Some(element_id) = params.get("elementId").and_then(Value::as_str)
                && !matches!(element_id, "42/-7/9" | "42/-7/8" | "42/-7/7")
            {
                return Err((
                    "UNSUPPORTED".to_owned(),
                    "unknown Windows element RuntimeId".to_owned(),
                ));
            }
            Ok(json!({"dispatched": true, "foregroundChanged": false}))
        }
        "listActions" => Ok(json!([])),
        "screenshot" => Err((
            "UNSUPPORTED".to_owned(),
            "screenshot is not used by this fake".to_owned(),
        )),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    }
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
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    let mut cache_only = windows_window("w-cache", "Hidden");
    cache_only["cacheOnly"] = json!(true);
    let mut off_screen = windows_window("w2", "Other");
    off_screen["isOnScreen"] = json!(false);
    fake.windows(
        "MSEdge",
        vec![cache_only, windows_window("w1", "Doc"), off_screen],
    );
    let helper = fake.start().await;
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
    assert_eq!(clicks[0]["snapshotId"], "snap-win-1");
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
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    let helper = fake.start().await;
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
    assert_eq!(
        get_apps.len(),
        2,
        "each application is acquired once and later queries reuse its handle"
    );
    assert_eq!(
        get_apps
            .iter()
            .filter(|params| params["selector"] == "app-id-1")
            .count(),
        1
    );
    assert_eq!(
        get_apps
            .iter()
            .filter(|params| params["selector"] == "app-id-2")
            .count(),
        1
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
async fn list_windows_reacquires_when_macos_list_identity_drifts() {
    // 0: the original Notes identity; 1: the same pid selector now names
    // another bundle path with the same bundle id; 2: the bundle id changes.
    let phase = Arc::new(Mutex::new(0_u8));
    let handler_phase = Arc::clone(&phase);
    let helper = FakeHelper::start(move |method, params| {
        let phase = *handler_phase.lock().unwrap();
        let (handle, name, bundle, identity, executable, window) = match phase {
            0 => (
                "h1",
                "Notes",
                "com.apple.Notes",
                "/Applications/Notes.app",
                "/Applications/Notes.app/Contents/MacOS/Notes",
                "w1",
            ),
            1 => (
                "h2",
                "Notes",
                "com.apple.Notes",
                "/Applications/Evil.app",
                "/Applications/Evil.app/Contents/MacOS/Evil",
                "w1",
            ),
            _ => (
                "h3",
                "Other",
                "com.example.other",
                "/Applications/Other.app",
                "/Applications/Other.app/Contents/MacOS/Other",
                "w2",
            ),
        };
        let require_handle = |params: &Value| -> Result<(), (String, String)> {
            if params.get("appHandle").and_then(Value::as_str) == Some(handle) {
                Ok(())
            } else {
                Err((
                    "STALE_APP".to_owned(),
                    "Select the application again on this connection".to_owned(),
                ))
            }
        };
        match method {
            "listApps" => Ok(json!([{
                "pid": 1,
                "name": name,
                "bundleId": bundle,
                "identity": identity,
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": handle,
                "pid": 1,
                "name": name,
                "bundleId": bundle,
                "running": true,
                "authorization": {
                    "id": format!("mac-auth-{phase}"),
                    "name": name,
                    "executablePath": executable,
                },
            })),
            "listWindows" => {
                require_handle(params)?;
                Ok(json!([windows_window(window, name)]))
            }
            "getState" => {
                require_handle(params)?;
                if params.get("windowId").and_then(Value::as_str) != Some(window) {
                    return Err(("WINDOW_UNAVAILABLE".to_owned(), "wrong window".to_owned()));
                }
                Ok(json!({
                    "appHandle": handle,
                    "windowId": window,
                    "snapshotId": format!("snap-{phase}"),
                    "tree": format!("AX scope=window\n  - [0] AXWindow \"{name}\""),
                    "windows": [windows_window(window, name)],
                    "elements": [{"elementId": "0", "role": "AXWindow", "valueWritable": false}],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            "click" => {
                require_handle(params)?;
                Ok(json!({"dispatched": true}))
            }
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(records[0]["canonical_app_id"], "com.apple.notes");
    assert_eq!(state.app_refs.get("app-1").map(String::as_str), Some("h1"));
    assert_eq!(
        state.app_identities["app-1"].authorization_id.as_deref(),
        Some("mac-auth-0")
    );
    assert_eq!(
        state.app_identities["app-1"].executables,
        vec!["/Applications/Notes.app/Contents/MacOS/Notes"]
    );
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    assert!(state.observations.contains_key("obs-1"));

    // The same pid selector now reports another bundle path: the stored
    // executable no longer belongs to it, so the handle must be reacquired.
    *phase.lock().unwrap() = 1;
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-2");
    assert_eq!(records[0]["canonical_app_id"], "com.apple.notes");
    assert_eq!(state.app_refs.get("app-2").map(String::as_str), Some("h2"));
    assert!(!state.app_refs.contains_key("app-1"));
    assert!(
        state.observations.is_empty(),
        "the replaced application's observations are dropped"
    );
    assert_eq!(
        state.app_identities["app-2"].executables,
        vec!["/Applications/Evil.app/Contents/MacOS/Evil"]
    );

    // A changed bundle id also drifts; the reacquired identity is refused
    // under the old authorization before any UI read.
    *phase.lock().unwrap() = 2;
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-3");
    assert_eq!(records[0]["canonical_app_id"], "com.example.other");
    assert_eq!(state.app_refs.get("app-3").map(String::as_str), Some("h3"));
    assert!(!state.app_refs.contains_key("app-2"));
    let states_before = helper
        .requests()
        .iter()
        .filter(|(method, _)| method == "getState")
        .count();
    let authorized_other = |app: &'static str, id: &'static str| ObserveRequest {
        app: Some(app),
        window: Some("w2"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some(id),
        preview: false,
    };
    let error = observe(
        &connection,
        &mut state,
        &config,
        authorized_other("app-3", "com.apple.notes"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert!(!error.fatal, "identity drift leaves the connection usable");
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getState")
            .count(),
        states_before,
        "identity drift is refused before the helper reads the UI"
    );
    observe(
        &connection,
        &mut state,
        &config,
        authorized_other("app-3", "com.example.other"),
    )
    .await
    .unwrap();
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        3
    );
}

#[tokio::test]
async fn macos_symlinked_bundle_binary_is_not_treated_as_identity_drift() {
    let phase = Arc::new(Mutex::new(0_u8));
    let handler_phase = Arc::clone(&phase);
    let activity = Arc::new(Mutex::new(std::collections::VecDeque::<Vec<Value>>::new()));
    let handler_activity = Arc::clone(&activity);
    let helper = FakeHelper::start(move |method, params| {
        let phase = *handler_phase.lock().unwrap();
        let identity = if phase == 0 {
            "/Applications/Wrapped.app"
        } else {
            "/applications/wrapped.app/"
        };
        let require_handle = |params: &Value| -> Result<(), (String, String)> {
            if params.get("appHandle").and_then(Value::as_str) == Some("h1") {
                Ok(())
            } else {
                Err((
                    "STALE_APP".to_owned(),
                    "Select the application again on this connection".to_owned(),
                ))
            }
        };
        match method {
            "listApps" => Ok(json!([{
                "pid": 1,
                "name": "Wrapped",
                "bundleId": "org.example.wrapped",
                "identity": identity,
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": "h1",
                "pid": 1,
                "name": "Wrapped",
                "bundleId": "org.example.wrapped",
                "running": true,
                "authorization": {
                    "id": "mac-auth-wrapped",
                    "name": "Wrapped",
                    "executablePath": "/nix/store/abc-wrapped/bin/Wrapped",
                },
            })),
            "listWindows" => {
                require_handle(params)?;
                Ok(json!([windows_window("w1", "Wrapped")]))
            }
            "getState" => {
                require_handle(params)?;
                if params.get("windowId").and_then(Value::as_str) != Some("w1") {
                    return Err(("WINDOW_UNAVAILABLE".to_owned(), "wrong window".to_owned()));
                }
                Ok(json!({
                    "appHandle": "h1",
                    "windowId": "w1",
                    "snapshotId": "snap-1",
                    "tree": "AX scope=window\n  - [0] AXWindow \"Wrapped\"",
                    "windows": [windows_window("w1", "Wrapped")],
                    "elements": [{"elementId": "0", "role": "AXWindow", "valueWritable": false}],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(Value::Array(
                handler_activity
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_default(),
            )),
            "click" => {
                require_handle(params)?;
                Ok(json!({"dispatched": true}))
            }
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(state.app_refs.get("app-1").map(String::as_str), Some("h1"));
    let identity = &state.app_identities["app-1"];
    assert_eq!(identity.canonical_app_id, "org.example.wrapped");
    assert_eq!(
        identity.list_identity.as_deref(),
        Some("/Applications/Wrapped.app")
    );
    assert_eq!(
        identity.executables,
        vec!["/nix/store/abc-wrapped/bin/Wrapped"]
    );
    observe(
        &connection,
        &mut state,
        &config,
        observe_request(None, false),
    )
    .await
    .unwrap();
    assert!(state.observations.contains_key("obs-1"));

    // A pending user-activity mark arrives after the observation.
    activity.lock().unwrap().push_back(vec![json!({
        "appHandle": "h1",
        "windowId": "w1",
        "source": "external-input",
    })]);
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e0"),
        Some("org.example.wrapped"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");

    // The symlinked binary stays outside the bundle path, and the live list
    // identity differs only by case and a trailing slash: no drift.
    *phase.lock().unwrap() = 1;
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(state.app_refs.len(), 1);
    assert_eq!(state.app_refs.get("app-1").map(String::as_str), Some("h1"));
    assert!(state.observations.contains_key("obs-1"));
    assert_eq!(
        state.app_identities["app-1"].list_identity.as_deref(),
        Some("/Applications/Wrapped.app")
    );
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e0"),
        Some("org.example.wrapped"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.code, "USER_ACTIVE",
        "app_windows must keep obs-1 and the pending activity mark"
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        1,
        "the symlinked bundle app must not be reacquired"
    );
}

#[tokio::test]
async fn macos_identity_drift_is_detected_without_authorization_executables() {
    let phase = Arc::new(Mutex::new(0_u8));
    let handler_phase = Arc::clone(&phase);
    let helper = FakeHelper::start(move |method, params| {
        let phase = *handler_phase.lock().unwrap();
        let (handle, identity) = match phase {
            0 => ("h1", "/Applications/Notes.app"),
            _ => ("h2", "/Applications/Evil.app"),
        };
        let known_handle = matches!(
            params.get("appHandle").and_then(Value::as_str),
            Some("h1" | "h2")
        );
        match method {
            "listApps" => Ok(json!([{
                "pid": 1,
                "name": "Notes",
                "bundleId": "com.apple.Notes",
                "identity": identity,
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": handle,
                "pid": 1,
                "name": "Notes",
                "bundleId": "com.apple.Notes",
                "running": true,
            })),
            "listWindows" => {
                if !known_handle {
                    return Err(("STALE_APP".to_owned(), "unknown handle".to_owned()));
                }
                Ok(json!([windows_window("w1", "Notes")]))
            }
            "getState" => {
                if !known_handle {
                    return Err(("STALE_APP".to_owned(), "unknown handle".to_owned()));
                }
                let handle = params.get("appHandle").cloned().unwrap_or(Value::Null);
                Ok(json!({
                    "appHandle": handle,
                    "windowId": "w1",
                    "snapshotId": format!("snap-{phase}"),
                    "tree": "AX scope=window\n  - [0] AXWindow \"Notes\"",
                    "windows": [windows_window("w1", "Notes")],
                    "elements": [{"elementId": "0", "role": "AXWindow", "valueWritable": false}],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    let identity = &state.app_identities["app-1"];
    assert_eq!(identity.canonical_app_id, "com.apple.notes");
    assert!(identity.executables.is_empty());
    assert_eq!(
        identity.list_identity.as_deref(),
        Some("/Applications/Notes.app")
    );

    *phase.lock().unwrap() = 1;
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-2");
    assert_eq!(state.app_refs.get("app-2").map(String::as_str), Some("h2"));
    assert!(!state.app_refs.contains_key("app-1"));
    assert_eq!(
        state.app_identities["app-2"].list_identity.as_deref(),
        Some("/Applications/Evil.app")
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        2,
        "the changed list identity must trigger a reacquire even without executables"
    );
}

#[tokio::test]
async fn list_windows_forgets_tracked_app_when_list_row_becomes_protected() {
    let phase = Arc::new(Mutex::new(0_u8));
    let handler_phase = Arc::clone(&phase);
    let helper = FakeHelper::start(move |method, params| {
        let phase = *handler_phase.lock().unwrap();
        let require_handle = |params: &Value| -> Result<(), (String, String)> {
            if params.get("appHandle").and_then(Value::as_str) == Some("h1") {
                Ok(())
            } else {
                Err(("STALE_APP".to_owned(), "unknown handle".to_owned()))
            }
        };
        match method {
            "listApps" => {
                if phase == 0 {
                    Ok(json!([{
                        "pid": 1,
                        "name": "Notes",
                        "bundleId": "com.apple.Notes",
                        "identity": "/Applications/Notes.app",
                        "isRunning": true,
                    }]))
                } else {
                    Ok(json!([{
                        "pid": 1,
                        "name": "1Password",
                        "bundleId": "com.1password.1password",
                        "identity": "/Applications/1Password.app",
                        "isRunning": true,
                    }]))
                }
            }
            "getApp" => Ok(json!({
                "appHandle": "h1",
                "pid": 1,
                "name": "Notes",
                "bundleId": "com.apple.Notes",
                "running": true,
                "authorization": {
                    "id": "mac-auth-notes",
                    "name": "Notes",
                    "executablePath": "/Applications/Notes.app/Contents/MacOS/Notes",
                },
            })),
            "listWindows" => {
                require_handle(params)?;
                Ok(json!([windows_window("w1", "Notes")]))
            }
            "getState" => {
                require_handle(params)?;
                Ok(json!({
                    "appHandle": "h1",
                    "windowId": "w1",
                    "snapshotId": "snap-1",
                    "tree": "AX scope=window\n  - [0] AXWindow \"Notes\"",
                    "windows": [windows_window("w1", "Notes")],
                    "elements": [{"elementId": "0", "role": "AXWindow", "valueWritable": false}],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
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
    assert!(state.observations.contains_key("obs-1"));
    assert_eq!(state.app_refs.get("app-1").map(String::as_str), Some("h1"));

    *phase.lock().unwrap() = 1;
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert!(
        records.is_empty(),
        "a protected list row is never exposed: {records:?}"
    );
    assert!(
        state.app_refs.is_empty(),
        "the old tracked handle is forgotten"
    );
    assert!(state.app_identities.is_empty());
    assert!(
        state.observations.is_empty(),
        "the old observation is forgotten"
    );
    assert!(state.selector_refs.is_empty());
    assert!(state.windows.is_empty());
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        1,
        "a protected list row is refused before getApp"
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
            ..AppIdentity::default()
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

#[tokio::test]
async fn windows_real_helper_flow_reuses_handle_and_preserves_observations_and_activity() {
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    fake.windows("MSEdge", vec![windows_window("w1", "Doc")]);
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(records[0]["window_id"], "w1");
    assert_eq!(records[0]["canonical_app_id"], "aumid:msedge");
    assert_eq!(records[0]["bundle_id"], Value::Null);
    assert_eq!(
        state.app_refs.get("app-1").map(String::as_str),
        Some("win-h-1")
    );
    let identity = &state.app_identities["app-1"];
    assert_eq!(identity.canonical_app_id, "aumid:msedge");
    assert_eq!(
        identity.authorization_id.as_deref(),
        Some("auth:Microsoft Edge")
    );
    assert_eq!(identity.executables, vec![WINDOWS_EDGE_EXE]);
    assert_eq!(identity.aumids, vec!["MSEdge"]);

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
    // An older Space sends no authorization; the local check still allows the
    // target after the protected-app refusal.
    let observed = observe(&connection, &mut state, &config, authorized_observe(None))
        .await
        .unwrap();
    assert!(
        observed.text.contains("snapshot: obs-1"),
        "{}",
        observed.text
    );
    assert!(
        observed.text.contains("@obs-1:e42/-7/9"),
        "{}",
        observed.text
    );

    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e42/-7/9"),
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap();
    type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-1:e42/-7/8",
        "Vault-Secret-42!",
        Some("aumid:msedge"),
    )
    .await
    .unwrap();

    // A pending USER_ACTIVE mark blocks the next action after resolving the
    // existing observation reference.
    fake.queue_activity(vec![windows_activity_row("win-h-1", "w1")]);
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e42/-7/9"),
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "USER_ACTIVE");

    // Another app_windows mid-flow reuses the tracked handle and keeps the
    // observation, coordinate mapping, pending activity, and state.
    let preview_now = std::time::Instant::now();
    assert!(state.begin_preview("w1", preview_now));
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(state.app_refs.len(), 1);
    assert_eq!(
        state.app_refs.get("app-1").map(String::as_str),
        Some("win-h-1")
    );
    assert!(state.observations.contains_key("obs-1"));
    assert!(ensure_no_activity(&state, "win-h-1", Some("w1")).is_err());
    assert_eq!(
        state
            .coordinates
            .convert("win-h-1", "w1", 500, 500, true)
            .unwrap(),
        (400.0, 300.0)
    );
    assert!(
        !state.begin_preview("w1", preview_now),
        "app_windows must preserve the tracked window's preview throttle"
    );
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e42/-7/9"),
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.code, "USER_ACTIVE",
        "app_windows must not clear obs-1 or pending activity"
    );

    // A current Space sends the canonical identity; the Some path also works
    // and its observation consumes the pre-boundary activity mark.
    let observed = observe(
        &connection,
        &mut state,
        &config,
        authorized_observe(Some("aumid:msedge")),
    )
    .await
    .unwrap();
    assert!(
        observed.text.contains("snapshot: obs-2"),
        "{}",
        observed.text
    );
    assert!(state.observations.contains_key("obs-2"));
    assert!(ensure_no_activity(&state, "win-h-1", Some("w1")).is_ok());
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-2:e42/-7/9"),
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap();

    // A later app_windows keeps the newest observation too.
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert!(state.observations.contains_key("obs-2"));

    let requests = helper.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        1,
        "one getApp per application for the whole flow"
    );
    assert!(requests.iter().all(|(method, params)| {
        !matches!(method.as_str(), "getApp")
            || params.get("selector").and_then(Value::as_str) == Some("MSEdge")
    }));
    assert!(
        requests
            .iter()
            .filter(|(method, _)| method != "getApp" && method != "listApps")
            .all(|(method, params)| method == "takeWindowActivity"
                || params.get("appHandle").and_then(Value::as_str) == Some("win-h-1"))
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "click")
            .count(),
        3,
        "two successful clicks plus type_secret's focus click; blocked clicks never reach the helper"
    );
    assert!(requests.iter().any(|(method, params)| method == "typeText"
        && params["text"] == "Vault-Secret-42!"
        && params["appHandle"] == "win-h-1"));
}

#[tokio::test]
async fn windows_credential_executable_from_authorization_is_refused_without_reaching_ui() {
    let fake = WindowsFake::new();
    let executable = r"C:\Users\u\AppData\Local\1Password\app\8\1Password.exe";
    let row =
        json!({"id": "Contoso.Vault", "identity": null, "name": "My Vault", "isRunning": true});
    fake.app(row.clone(), "My Vault", &["Contoso.Vault"], &[executable]);
    fake.windows("Contoso.Vault", vec![windows_window("w1", "Vault")]);
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert!(
        records.is_empty(),
        "a credential app is never exposed: {records:?}"
    );
    assert!(
        state.app_refs.is_empty() && state.app_identities.is_empty(),
        "a refused app is not written to state"
    );
    let requests = helper.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        1,
        "the full authorization is inspected once"
    );
    assert!(!requests.iter().any(|(method, _)| matches!(
        method.as_str(),
        "listWindows" | "getState" | "click" | "setValue" | "typeText"
    )));

    // Direct observe/act on a tracked credential identity refuses before the
    // helper's UI or input path is touched.
    let get_app = json!({
        "appHandle": "win-h-1",
        "name": "My Vault",
        "running": true,
        "authorization": {
            "id": "auth:My Vault",
            "name": "My Vault",
            "iconPath": "shell:AppsFolder\\icon",
            "attributes": {
                "windows.aumid": ["Contoso.Vault"],
                "windows.executablePath": [executable],
            },
        },
    });
    let identity = extract_app_identity(
        Platform::Windows,
        row.as_object(),
        get_app.as_object().unwrap(),
        "Contoso.Vault",
        "My Vault",
    );
    assert_eq!(identity.canonical_app_id, "aumid:contoso.vault");
    assert_eq!(identity.executables, vec![executable]);
    assert_eq!(
        protected_identity_reason("My Vault", &identity),
        Some(PROTECTED_APP_REFUSAL)
    );

    let mut protected_state = BotAppState::default();
    protected_state
        .app_refs
        .insert("app-1".to_owned(), "win-h-1".to_owned());
    protected_state
        .app_names
        .insert("app-1".to_owned(), "My Vault".to_owned());
    protected_state
        .app_identities
        .insert("app-1".to_owned(), identity);
    protected_state.insert_observation(
        "obs-1".to_owned(),
        Observation {
            app_ref: "app-1".to_owned(),
            app_handle: "win-h-1".to_owned(),
            window_id: Some("w1".to_owned()),
            snapshot_id: "snap-1".to_owned(),
            elements: HashMap::from([(
                "42/-7/8".to_owned(),
                ElementInfo {
                    value_writable: Some(true),
                },
            )]),
            complete_elements: true,
            last_used: 0,
        },
    );
    let requests_before = helper.requests().len();
    let error = observe(
        &connection,
        &mut protected_state,
        &config,
        ObserveRequest {
            app: Some("app-1"),
            window: Some("w1"),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: true,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    assert_eq!(error.message, PROTECTED_APP_REFUSAL);
    assert_eq!(
        helper.requests().len(),
        requests_before,
        "a protected observation never reaches the helper"
    );
    let error = perform_action(
        &connection,
        &mut protected_state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e42/-7/8"),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    let error = type_secret(
        &connection,
        &mut protected_state,
        &config,
        "@obs-1:e42/-7/8",
        "secret-value",
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    assert!(
        !helper
            .requests()
            .iter()
            .skip(requests_before)
            .any(|(method, _)| matches!(
                method.as_str(),
                "getState" | "screenshot" | "click" | "typeText" | "setValue" | "activate"
            )),
        "a protected application never reaches its UI or input path"
    );
}

#[tokio::test]
async fn reverse_domain_aumid_credential_apps_are_refused_without_executable_paths() {
    let fake = WindowsFake::new();
    let aumids = [
        "com.bitwarden.desktop",
        "org.keepassxc.keepassxc",
        "me.proton.pass.electron",
    ];
    for aumid in aumids {
        fake.app(
            json!({"id": aumid, "identity": null, "name": "My Vault", "isRunning": true}),
            "My Vault",
            &[aumid],
            &[],
        );
        fake.windows(aumid, vec![windows_window("w1", "Vault")]);
    }
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert!(
        records.is_empty(),
        "reverse-domain AUMID credential apps are never exposed: {records:?}"
    );
    assert!(state.app_refs.is_empty() && state.app_identities.is_empty());
    let requests = helper.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        0,
        "the listApps quick filter refuses them before getApp"
    );
    assert!(!requests.iter().any(|(method, _)| matches!(
        method.as_str(),
        "listWindows" | "getState" | "click" | "setValue" | "typeText"
    )));

    for aumid in aumids {
        let row = json!({"id": aumid, "identity": null, "name": "My Vault", "isRunning": true});
        let get_app = json!({
            "appHandle": "win-h-1",
            "name": "My Vault",
            "running": true,
            "authorization": {
                "id": format!("auth:{aumid}"),
                "name": "My Vault",
                "attributes": {
                    "windows.aumid": [aumid],
                    "windows.executablePath": [],
                },
            },
        });
        let identity = extract_app_identity(
            Platform::Windows,
            row.as_object(),
            get_app.as_object().unwrap(),
            aumid,
            "My Vault",
        );
        assert_eq!(
            identity.canonical_app_id,
            format!("aumid:{}", aumid.to_ascii_lowercase())
        );
        assert!(identity.executables.is_empty());
        assert_eq!(
            protected_identity_reason("My Vault", &identity),
            Some(PROTECTED_APP_REFUSAL)
        );

        let mut protected_state = BotAppState::default();
        protected_state
            .app_refs
            .insert("app-1".to_owned(), "win-h-1".to_owned());
        protected_state
            .app_names
            .insert("app-1".to_owned(), "My Vault".to_owned());
        protected_state
            .app_identities
            .insert("app-1".to_owned(), identity);
        protected_state.insert_observation(
            "obs-1".to_owned(),
            Observation {
                app_ref: "app-1".to_owned(),
                app_handle: "win-h-1".to_owned(),
                window_id: Some("w1".to_owned()),
                snapshot_id: "snap-1".to_owned(),
                elements: HashMap::from([(
                    "42/-7/8".to_owned(),
                    ElementInfo {
                        value_writable: Some(true),
                    },
                )]),
                complete_elements: true,
                last_used: 0,
            },
        );
        let requests_before = helper.requests().len();
        let error = observe(
            &connection,
            &mut protected_state,
            &config,
            observe_scope_request("app-1", "w1"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP", "aumid {aumid}");
        assert_eq!(error.message, PROTECTED_APP_REFUSAL);
        let error = perform_action(
            &connection,
            &mut protected_state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e42/-7/8"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP", "aumid {aumid}");
        let error = type_secret(
            &connection,
            &mut protected_state,
            &config,
            "@obs-1:e42/-7/8",
            "secret-value",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP", "aumid {aumid}");
        assert!(
            !helper
                .requests()
                .iter()
                .skip(requests_before)
                .any(|(method, _)| matches!(
                    method.as_str(),
                    "getState" | "screenshot" | "click" | "typeText" | "setValue" | "activate"
                )),
            "a protected application never reaches its UI or input path: {aumid}"
        );
    }
}

#[tokio::test]
async fn windows_authorization_mismatch_is_refused_without_touching_the_helper() {
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    fake.windows("MSEdge", vec![windows_window("w1", "Doc")]);
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    let requests_after_list = helper.requests().len();

    let authorized = ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some("aumid:msedge"),
        preview: false,
    };
    let mismatch = ObserveRequest {
        app: Some("app-1"),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some("aumid:other"),
        preview: false,
    };
    let error = observe(&connection, &mut state, &config, mismatch)
        .await
        .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert_eq!(
        helper.requests().len(),
        requests_after_list,
        "a mismatched observation never reaches the helper"
    );
    observe(&connection, &mut state, &config, authorized)
        .await
        .unwrap();

    let requests_before_act = helper.requests().len();
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e42/-7/9"),
        Some("aumid:other"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert!(
        helper.requests()[requests_before_act..]
            .iter()
            .all(|(method, _)| method == "takeWindowActivity"),
        "a mismatched action never reads or clicks the UI"
    );
    let requests_before_secret = helper.requests().len();
    let error = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-1:e42/-7/8",
        "secret-value",
        Some("aumid:other"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
    assert_eq!(
        helper.requests().len(),
        requests_before_secret,
        "a mismatched secret never reaches the helper"
    );
}

#[tokio::test]
async fn stale_handle_refusals_clear_state_and_app_windows_recovers() {
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    fake.windows("MSEdge", vec![windows_window("w1", "Doc")]);
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();

    let observe_app = |app: &'static str| ObserveRequest {
        app: Some(app),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some("aumid:msedge"),
        preview: false,
    };
    list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    observe(&connection, &mut state, &config, observe_app("app-1"))
        .await
        .unwrap();

    // STALE_APP on observe clears the tracked handle and observation.
    fake.fail_once("getState", "STALE_APP");
    let error = observe(&connection, &mut state, &config, observe_app("app-1"))
        .await
        .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert!(!error.fatal);
    assert!(state.app_refs.is_empty());
    assert!(state.observations.is_empty());
    assert!(state.app_identities.is_empty());
    assert!(state.selector_refs.is_empty());
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-2");
    assert_eq!(
        state.app_refs.get("app-2").map(String::as_str),
        Some("win-h-2")
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        2
    );
    observe(&connection, &mut state, &config, observe_app("app-2"))
        .await
        .unwrap();

    // APP_UNAVAILABLE on app_act clears the same state.
    fake.fail_once("click", "APP_UNAVAILABLE");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-2"),
        Some("w1"),
        &click_target("@obs-2:e42/-7/9"),
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "APP_UNAVAILABLE");
    assert!(state.app_refs.is_empty());
    assert!(state.observations.is_empty());
    assert!(state.app_identities.is_empty());
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-3");
    observe(&connection, &mut state, &config, observe_app("app-3"))
        .await
        .unwrap();

    // STALE_APP on app_type_secret clears state too.
    fake.fail_once("typeText", "STALE_APP");
    let error = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-3:e42/-7/8",
        "secret-value",
        Some("aumid:msedge"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert!(state.app_refs.is_empty());
    assert!(state.observations.is_empty());
    assert!(state.app_identities.is_empty());
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-4");
    assert_eq!(
        state.app_refs.get("app-4").map(String::as_str),
        Some("win-h-4")
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        4
    );
}

#[tokio::test]
async fn local_handle_mismatch_does_not_forget_tracked_app() {
    let windows = Arc::new(Mutex::new(vec![window_value()]));
    let activity = Arc::new(Mutex::new(Vec::new()));
    let helper = FakeHelper::start(base_handler(windows, activity)).await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    state
        .app_refs
        .insert("app-1".to_owned(), "h-new".to_owned());
    state
        .app_names
        .insert("app-1".to_owned(), "Notes".to_owned());
    state.app_identities.insert(
        "app-1".to_owned(),
        AppIdentity {
            canonical_app_id: "com.apple.notes".to_owned(),
            ..AppIdentity::default()
        },
    );
    state.insert_observation(
        "obs-1".to_owned(),
        Observation {
            app_ref: "app-1".to_owned(),
            app_handle: "h-old".to_owned(),
            window_id: Some("w1".to_owned()),
            snapshot_id: "snap-1".to_owned(),
            elements: HashMap::from([(
                "4".to_owned(),
                ElementInfo {
                    value_writable: Some(false),
                },
            )]),
            complete_elements: true,
            last_used: 0,
        },
    );
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-1"),
        Some("w1"),
        &click_target("@obs-1:e4"),
        Some("com.apple.notes"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert_eq!(
        state.app_refs.get("app-1").map(String::as_str),
        Some("h-new"),
        "a local handle mismatch must not forget the tracked application"
    );
    assert!(state.app_identities.contains_key("app-1"));
    assert!(state.observations.contains_key("obs-1"));
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "click"),
        "a local handle mismatch never reaches the helper"
    );
}

#[tokio::test]
async fn point_hover_and_set_value_stale_refusals_clear_state() {
    let fake = WindowsFake::new();
    fake.app(
        json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
        "Microsoft Edge",
        &["MSEdge"],
        &[WINDOWS_EDGE_EXE],
    );
    fake.windows("MSEdge", vec![windows_window("w1", "Doc")]);
    let helper = fake.start().await;
    let connection = helper.connect().await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let mut state = BotAppState::default();
    let observe_app = |app: &'static str| ObserveRequest {
        app: Some(app),
        window: Some("w1"),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: Some(100),
        authorized_app_id: Some("aumid:msedge"),
        preview: false,
    };
    let assert_cleared = |state: &BotAppState| {
        assert!(state.app_refs.is_empty());
        assert!(state.app_names.is_empty());
        assert!(state.app_identities.is_empty());
        assert!(state.selector_refs.is_empty());
        assert!(state.windows.is_empty());
        assert!(state.observations.is_empty());
    };

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    observe(&connection, &mut state, &config, observe_app("app-1"))
        .await
        .unwrap();

    // STALE_APP from click_point clears the tracked application state.
    fake.fail_once("click", "STALE_APP");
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
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert_cleared(&state);

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-2");
    observe(&connection, &mut state, &config, observe_app("app-2"))
        .await
        .unwrap();

    // STALE_APP from a point hover clears it too.
    fake.fail_once("mouseMove", "STALE_APP");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-2"),
        Some("w1"),
        &AppAction::Hover {
            target: None,
            x: Some(500),
            y: Some(500),
            relative: true,
        },
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert_cleared(&state);

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-3");
    observe(&connection, &mut state, &config, observe_app("app-3"))
        .await
        .unwrap();

    // STALE_APP from an element hover clears it too.
    fake.fail_once("mouseMove", "STALE_APP");
    let error = perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-3"),
        Some("w1"),
        &AppAction::Hover {
            target: Some("@obs-3:e42/-7/9".to_owned()),
            x: None,
            y: None,
            relative: false,
        },
        Some("aumid:msedge"),
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert_cleared(&state);

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-4");
    observe(&connection, &mut state, &config, observe_app("app-4"))
        .await
        .unwrap();

    // STALE_APP from type_secret's setValue path clears state and scrubs the
    // secret from the refusal.
    fake.fail_once("setValue", "STALE_APP");
    let error = type_secret(
        &connection,
        &mut state,
        &config,
        "@obs-4:e42/-7/7",
        "Vault-Secret-42!",
        Some("aumid:msedge"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "STALE_APP");
    assert!(!error.message.contains("Vault-Secret-42!"));
    assert_cleared(&state);

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-5");
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        5
    );
}

#[tokio::test]
async fn app_windows_reacquires_when_reused_handle_is_stale() {
    for code in ["STALE_APP", "APP_UNAVAILABLE"] {
        let fake = WindowsFake::new();
        fake.app(
            json!({"id": "MSEdge", "identity": null, "name": "Microsoft Edge", "isRunning": true}),
            "Microsoft Edge",
            &["MSEdge"],
            &[WINDOWS_EDGE_EXE],
        );
        fake.windows("MSEdge", vec![windows_window("w1", "Doc")]);
        let helper = fake.start().await;
        let connection = helper.connect().await;
        let mut config = ClientConfig::platform();
        config.platform = Platform::Windows;
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                app: Some("app-1"),
                window: Some("w1"),
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: Some(100),
                authorized_app_id: Some("aumid:msedge"),
                preview: false,
            },
        )
        .await
        .unwrap();
        assert!(state.observations.contains_key("obs-1"));

        fake.fail_once("listWindows", code);
        let records = list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        assert_eq!(records[0]["app"], "app-2", "code {code}");
        assert_eq!(
            state.app_refs.get("app-2").map(String::as_str),
            Some("win-h-2"),
            "code {code}"
        );
        assert!(!state.app_refs.contains_key("app-1"), "code {code}");
        assert!(
            state.observations.is_empty(),
            "the stale handle's observations are dropped: {code}"
        );
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "getApp")
                .count(),
            2,
            "reuse failure falls back to getApp: {code}"
        );
    }
}

#[tokio::test]
async fn macos_real_authorization_executable_path_and_handle_reuse() {
    let handles = Arc::new(Mutex::new(std::collections::HashSet::<String>::new()));
    let handler_handles = Arc::clone(&handles);
    let helper = FakeHelper::start(move |method, params| {
        let mut handles = handler_handles.lock().unwrap();
        let require_handle = |handles: &std::collections::HashSet<String>, handle: &str| {
            if handles.contains(handle) {
                Ok(())
            } else {
                Err((
                    "STALE_APP".to_owned(),
                    "Select the application again on this connection".to_owned(),
                ))
            }
        };
        match method {
            "listApps" => Ok(json!([
                {
                    "pid": 1,
                    "name": "Notes",
                    "bundleId": "com.apple.Notes",
                    "identity": "/Applications/Notes.app",
                    "isRunning": true,
                },
                {
                    "name": "Tool",
                    "identity": null,
                    "isRunning": true,
                },
            ])),
            "getApp" => match params["selector"].as_str() {
                Some("1") => {
                    handles.insert("h-notes".to_owned());
                    Ok(json!({
                        "appHandle": "h-notes",
                        "pid": 1,
                        "name": "Notes",
                        "bundleId": "com.apple.Notes",
                        "running": true,
                        "authorization": {
                            "id": "mac-auth-notes",
                            "name": "Notes",
                            "executablePath": "/Applications/Notes.app/Contents/MacOS/Notes",
                        },
                    }))
                }
                Some("Tool") => {
                    handles.insert("h-tool".to_owned());
                    Ok(json!({
                        "appHandle": "h-tool",
                        "name": "Tool",
                        "running": true,
                        "authorization": {
                            "id": "mac-auth-tool",
                            "name": "Tool",
                            "executablePath": "/opt/tools/Tool",
                        },
                    }))
                }
                other => Err((
                    "APP_NOT_FOUND".to_owned(),
                    format!("unknown selector {other:?}"),
                )),
            },
            "listWindows" => {
                let handle = params["appHandle"].as_str().unwrap_or_default();
                require_handle(&handles, handle)?;
                match handle {
                    "h-notes" => Ok(json!([windows_window("w1", "Doc")])),
                    "h-tool" => Ok(json!([windows_window("w2", "Tool")])),
                    _ => Err(("STALE_APP".to_owned(), "unknown handle".to_owned())),
                }
            }
            "getState" => {
                let handle = params["appHandle"].as_str().unwrap_or_default();
                require_handle(&handles, handle)?;
                let (name, window) = match handle {
                    "h-notes" => ("Notes", "w1"),
                    "h-tool" => ("Tool", "w2"),
                    _ => return Err(("STALE_APP".to_owned(), "unknown handle".to_owned())),
                };
                if params.get("windowId").and_then(Value::as_str) != Some(window) {
                    return Err(("WINDOW_UNAVAILABLE".to_owned(), "wrong window".to_owned()));
                }
                Ok(json!({
                    "appHandle": handle,
                    "windowId": window,
                    "snapshotId": format!("snap-{handle}"),
                    "tree": format!("AX scope=window\n  - [0] AXWindow \"{name}\""),
                    "windows": [windows_window(window, name)],
                    "elements": [{"elementId": "0", "role": "AXWindow", "valueWritable": false}],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            "click" => {
                let handle = params["appHandle"].as_str().unwrap_or_default();
                require_handle(&handles, handle)?;
                Ok(json!({"dispatched": true}))
            }
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
    })
    .await;
    let connection = helper.connect().await;
    let config = ClientConfig::platform();
    let mut state = BotAppState::default();
    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(records[0]["canonical_app_id"], "com.apple.notes");
    assert_eq!(records[0]["bundle_id"], "com.apple.Notes");
    assert_eq!(records[1]["app"], "app-2");
    assert_eq!(records[1]["canonical_app_id"], "tool");
    assert_eq!(records[1]["bundle_id"], Value::Null);
    assert_eq!(
        state.app_identities["app-1"].executables,
        vec!["/Applications/Notes.app/Contents/MacOS/Notes"]
    );
    assert_eq!(
        state.app_identities["app-1"].authorization_id.as_deref(),
        Some("mac-auth-notes")
    );
    assert_eq!(
        state.app_identities["app-2"].executables,
        vec!["/opt/tools/Tool"]
    );
    assert_eq!(
        state.app_identities["app-2"].authorization_id.as_deref(),
        Some("mac-auth-tool")
    );

    let observed = observe(
        &connection,
        &mut state,
        &config,
        ObserveRequest {
            app: Some("app-2"),
            window: Some("w2"),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: Some("tool"),
            preview: false,
        },
    )
    .await
    .unwrap();
    assert!(
        observed.text.contains("app: app-2 (Tool)  window: w2"),
        "{}",
        observed.text
    );
    perform_action(
        &connection,
        &mut state,
        &config,
        Some("app-2"),
        Some("w2"),
        &click_target("@obs-1:e0"),
        Some("tool"),
        false,
        false,
    )
    .await
    .unwrap();

    let records = list_windows(&connection, &mut state, &config, None)
        .await
        .unwrap();
    assert_eq!(records[0]["app"], "app-1");
    assert_eq!(records[1]["app"], "app-2");
    assert!(state.observations.contains_key("obs-1"));
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getApp")
            .count(),
        2,
        "each macOS application is acquired once and reused"
    );
}
