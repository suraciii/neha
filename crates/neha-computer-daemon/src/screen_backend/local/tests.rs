//! No real desktop is opened. A script replays the v1.4.1 JSON contract and
//! records delivered input, while the real process-tree check runs on Linux.
use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt as _;

const DRIVER: &str = r##"#!/bin/sh
set -eu
cd "${0%/*}"
cmd=$1
case $cmd in
    status|permissions|list-windows) data=$(cat "$cmd.json") ;;
    snapshot)
        [ "$2" = --window-id ] && [ "$4" = -i ]
        id=$(cat generation)
        mkdir -p "$AGENT_DESKTOP_HOME/snapshots/$id"
        cp refs.json "$AGENT_DESKTOP_HOME/snapshots/$id/refmap.json"
        data=$(printf '{"window":{"id":"%s"},"snapshot_id":"%s","tree":{"ref_id":"@%s:e1"}}' "$3" "$id" "$id") ;;
    click|type|set-value|scroll)
        printf '%s\n' "$@" >> delivered
        cat >> delivered
        data='{"disposition":{"delivery":"delivered_verified","retry":"unsafe"}}' ;;
    *) exit 2 ;;
esac
printf '{"version":"2.7","ok":true,"command":"%s","data":%s}\n' "$cmd" "$data"
"##;

struct Fixture {
    root: TempDir,
    install: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("agent-desktop/1.4.1");
        fs::create_dir_all(&install).unwrap();
        let mut receipt = String::new();
        for (name, bytes) in [
            ("agent-desktop", DRIVER),
            ("agent-desktop-linux-clipboard-owner", "unused helper"),
        ] {
            fs::write(install.join(name), bytes).unwrap();
            fs::set_permissions(install.join(name), fs::Permissions::from_mode(0o700)).unwrap();
            let hash: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            receipt += &format!("{hash}  {name}\n");
        }
        fs::write(install.join("SHA256SUMS"), receipt).unwrap();
        let fixture = Self { root, install };
        fixture.status("1.4.1", "granted");
        fixture
    }
    fn status(&self, version: &str, accessibility: &str) {
        let permissions = json!({"accessibility":{"state":accessibility}});
        fs::write(
            self.install.join("permissions.json"),
            permissions.to_string(),
        )
        .unwrap();
        fs::write(self.install.join("status.json"), json!({"version":version,"platform":"linux","permissions":permissions,"supported_surfaces":["window"]}).to_string()).unwrap();
    }
    fn window(&self, name: &str, pid: u32, instance: &str, generation: &str) {
        let w = |id, pid| json!({"id":id,"title":"title","app_name":"Fixture","accessible":true,"pid":pid,"process_instance":instance});
        fs::write(
            self.install.join("list-windows.json"),
            json!([w(name, pid), w("self", std::process::id())]).to_string(),
        )
        .unwrap();
        fs::write(self.install.join("refs.json"), json!({"inner":{"@e1":{"pid":pid,"process_instance":instance,"source_window_id":name}}}).to_string()).unwrap();
        fs::write(self.install.join("generation"), generation).unwrap();
    }
    fn named_window(&self, name: &str, app_name: &str, pid: u32, instance: &str, generation: &str) {
        let w = |id, app_name, pid| json!({"id":id,"title":"title","app_name":app_name,"accessible":true,"pid":pid,"process_instance":instance});
        fs::write(
            self.install.join("list-windows.json"),
            json!([
                w(name, app_name, pid),
                w("self", "Fixture", std::process::id())
            ])
            .to_string(),
        )
        .unwrap();
        fs::write(self.install.join("refs.json"), json!({"inner":{"@e1":{"pid":pid,"process_instance":instance,"source_window_id":name}}}).to_string()).unwrap();
        fs::write(self.install.join("generation"), generation).unwrap();
    }
    fn screen(&self) -> LocalApps {
        LocalApps::new(self.root.path())
    }
}

#[tokio::test]
async fn corrupt_absent_wrong_version_and_denied_drivers_fail_closed() {
    assert!(!LocalApps::default().probe().await.0);
    let fixture = Fixture::new();
    let screen = fixture.screen();
    assert!(screen.probe().await.0);
    fixture.status("1.4.1", "denied");
    let (ready, reported) = screen.probe().await;
    assert!(!ready);
    assert_eq!(reported[0].state, "denied");
    assert_eq!(screen.permissions().await, reported);
    assert!(
        screen
            .perform_app("bot", &ScreenCommand::AppWindows { query: None })
            .await
            .unwrap_err()
            .contains("permission")
    );
    fixture.status("1.3.1", "granted");
    assert!(!screen.probe().await.0);
    fixture.status("1.4.1", "granted");
    fs::write(
        fixture.install.join("agent-desktop-linux-clipboard-owner"),
        "damaged",
    )
    .unwrap();
    assert!(!screen.probe().await.0);
}

#[tokio::test]
async fn only_the_current_bots_verified_window_instance_receives_input() {
    let fixture = Fixture::new();
    let screen = fixture.screen();
    // PID 1 is a live process outside the test's own tree. The driver never
    // sends OS input; it only records the command line it received.
    fixture.window("notes", 1, "first", "snap1");
    let windows = screen
        .perform_app("a", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap();
    assert_eq!(windows.as_array().unwrap().len(), 1);
    assert_eq!(windows[0]["id"], "notes");
    let snapshot = |window: &str| ScreenCommand::AppSnapshot {
        window: window.into(),
    };
    let click = |target: &str| ScreenCommand::AppClick {
        target: target.into(),
    };
    assert_eq!(
        screen
            .perform_app("a", &snapshot("self"))
            .await
            .unwrap_err(),
        SELF
    );
    let data = screen.perform_app("a", &snapshot("notes")).await.unwrap();
    let target = data["tree"]["ref_id"].as_str().unwrap();
    screen.perform_app("a", &click(target)).await.unwrap();
    screen
        .perform_app(
            "a",
            &ScreenCommand::AppType {
                target: target.into(),
                text: "--headed".into(),
            },
        )
        .await
        .unwrap();
    let delivered = fixture.install.join("delivered");
    let actions = fs::read_to_string(&delivered).unwrap();
    assert_eq!(
        actions,
        "click\n@snap1:e1\ntype\n@snap1:e1\n--stdin\n--headed"
    );
    assert_eq!(
        screen.perform_app("b", &click(target)).await.unwrap_err(),
        STALE
    );
    assert_eq!(
        fixture
            .screen()
            .perform_app("a", &click(target))
            .await
            .unwrap_err(),
        STALE
    );
    fixture.status("1.4.1", "denied");
    assert!(screen.perform_app("a", &snapshot("notes")).await.is_err());
    fixture.status("1.4.1", "granted");
    assert_eq!(
        screen.perform_app("a", &click(target)).await.unwrap_err(),
        STALE
    );
    screen.perform_app("a", &snapshot("notes")).await.unwrap();
    fixture.window("notes", 1, "reused-pid", "snap2");
    assert_eq!(
        screen.perform_app("a", &click(target)).await.unwrap_err(),
        STALE
    );
    fixture.window("other", 1, "first", "snap2");
    screen.perform_app("a", &snapshot("other")).await.unwrap();
    assert_eq!(
        screen.perform_app("a", &click(target)).await.unwrap_err(),
        STALE
    );
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    fixture.window("other", child.id(), "child", "snap3");
    let refused = screen.perform_app("a", &click("@snap2:e1")).await;
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(refused.unwrap_err(), SELF);
    assert_eq!(fs::read_to_string(delivered).unwrap(), actions);
}

#[tokio::test]
#[allow(unsafe_code)]
async fn a_successful_driver_terminates_its_background_helper() {
    const SUBREAPER: &str = "NEHA_TEST_DRIVER_SUBREAPER";
    if std::env::var_os(SUBREAPER).is_none() {
        // Only this isolated test process adopts the orphaned fake helper.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "screen_backend::local::tests::a_successful_driver_terminates_its_background_helper"])
            .env(SUBREAPER, "1").status().unwrap();
        assert!(status.success());
        return;
    }
    // SAFETY: prctl enables child subreaping for this dedicated process.
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        0
    );
    let root = tempfile::tempdir().unwrap();
    let pidfile = root.path().join("pid");
    let binary = root.path().join("agent-desktop");
    fs::write(
        &binary,
        r#"#!/bin/sh
sleep 5 </dev/null >/dev/null 2>&1 &
echo $! > "$AGENT_DESKTOP_HOME/pid"
printf '%s' '{"version":"2.7","command":"status","ok":true,"data":{}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    cli::call(&binary, root.path(), &["status"], None)
        .await
        .unwrap();
    let helper = fs::read_to_string(pidfile)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    let mut status = 0;
    // SAFETY: waitpid writes into status and only waits on this test's helper.
    assert_eq!(unsafe { libc::waitpid(helper, &mut status, 0) }, helper);
    assert!(libc::WIFSIGNALED(status));
    assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
}

fn write_dsh_candidate(root: &Path, helper_script: &str, valid_receipt: bool) -> PathBuf {
    let install = root.join("dsh-cua").join("0.4.0-alpha.1");
    let helper = install
        .join("DSH Computer Use.app")
        .join("Contents")
        .join("MacOS")
        .join("dsh-cua-native");
    fs::create_dir_all(helper.parent().unwrap()).unwrap();
    fs::write(&helper, helper_script).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(install.join("cua-helper.json"), "{}").unwrap();
    let helper_hash: String = Sha256::digest(helper_script.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let helper_hash = if valid_receipt {
        helper_hash
    } else {
        "0".repeat(64)
    };
    let manifest_hash: String = Sha256::digest(b"{}")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let receipt = format!(
        "{manifest_hash}  cua-helper.json\n{helper_hash}  DSH Computer Use.app/Contents/MacOS/dsh-cua-native\n"
    );
    fs::write(install.join("SHA256SUMS"), receipt).unwrap();
    install
}

#[tokio::test]
async fn a_damaged_or_unreachable_dsh_helper_falls_back_to_agent_desktop() {
    let fixture = Fixture::new();
    // No DSH CUA installation: the legacy driver is reported.
    let (ready, _, driver) = fixture.screen().app_ready().await;
    assert!(ready);
    assert_eq!(driver, real_driver_agent_desktop());

    // A damaged receipt refuses the candidate without running its helper and
    // falls back to the CLI installed under the same configuration directory.
    let marker = fixture.root.path().join("ran-broken");
    write_dsh_candidate(
        fixture.root.path(),
        &format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
        false,
    );
    let (ready, _, driver) = LocalApps::new(fixture.root.path()).app_ready().await;
    assert!(ready);
    assert_eq!(driver, real_driver_agent_desktop());
    assert!(!marker.exists());

    // A verified helper that cannot start still falls back to the CLI.
    let marker = fixture.root.path().join("ran-unreachable");
    let valid_root = tempfile::tempdir().unwrap();
    write_dsh_candidate(
        valid_root.path(),
        &format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display()),
        true,
    );
    // The fallback needs the agent-desktop installation under the same
    // configuration directory that names the DSH candidate.
    let agent_root = valid_root.path().join("agent-desktop").join("1.4.1");
    fs::create_dir_all(&agent_root).unwrap();
    let fixture_with_agent = Fixture::new();
    for name in ["agent-desktop", "agent-desktop-linux-clipboard-owner"] {
        fs::copy(fixture_with_agent.install.join(name), agent_root.join(name)).unwrap();
    }
    let permissions = fixture_with_agent.install.join("permissions.json");
    fs::write(
        agent_root.join("permissions.json"),
        fs::read_to_string(permissions).unwrap(),
    )
    .unwrap();
    fs::write(
        agent_root.join("status.json"),
        fs::read_to_string(fixture_with_agent.install.join("status.json")).unwrap(),
    )
    .unwrap();
    fs::write(agent_root.join("list-windows.json"), "[]").unwrap();
    let hex = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let receipt = hex(&fs::read(agent_root.join("agent-desktop")).unwrap());
    let helper_receipt =
        hex(&fs::read(agent_root.join("agent-desktop-linux-clipboard-owner")).unwrap());
    fs::write(
        agent_root.join("SHA256SUMS"),
        format!(
            "{receipt}  agent-desktop\n{helper_receipt}  agent-desktop-linux-clipboard-owner\n"
        ),
    )
    .unwrap();
    let screen = LocalApps::new(valid_root.path());
    let (ready, _, driver) = screen.app_ready().await;
    assert_eq!(driver, real_driver_agent_desktop());
    assert!(ready);
    assert!(marker.exists(), "the verified helper was attempted once");

    // With neither driver usable the greeting reports none and actions fail
    // with a readable refusal rather than silently doing nothing.
    let only_dsh_root = tempfile::tempdir().unwrap();
    write_dsh_candidate(only_dsh_root.path(), "#!/bin/sh\nexit 1\n", true);
    let screen = LocalApps::new(only_dsh_root.path());
    let (ready, _, driver) = screen.app_ready().await;
    assert!(!ready);
    assert_eq!(driver, neha::computer::AppControlDriver::None);
    let error = screen
        .perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap_err();
    assert!(error.contains("DSH CUA helper is unavailable"), "{error}");
}

fn real_driver_agent_desktop() -> neha::computer::AppControlDriver {
    neha::computer::AppControlDriver::AgentDesktop
}

fn preview_window(window_id: &str, title: &str) -> Value {
    json!({
        "windowId": window_id,
        "title": title,
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "isOnScreen": true,
        "onCurrentSpace": true,
    })
}

fn preview_png() -> String {
    use image::ImageEncoder as _;
    let frame = image::RgbImage::from_pixel(2, 2, image::Rgb([40, 80, 120]));
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(frame.as_raw(), 2, 2, image::ExtendedColorType::Rgb8)
        .unwrap();
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
}

fn preview_handler(
    windows: Vec<Value>,
    screen_recording: bool,
) -> impl Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static {
    let png = preview_png();
    move |method, params| match method {
        "getCapabilities" => Ok(json!({
            "permissions": {"accessibility": true, "screenRecording": screen_recording},
        })),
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
        "listWindows" => Ok(Value::Array(windows.clone())),
        "getState" => {
            let window = params
                .get("windowId")
                .and_then(Value::as_str)
                .unwrap_or("w1");
            Ok(json!({
                "appHandle": "h1",
                "windowId": window,
                "snapshotId": "snap-1",
                "tree": "AX scope=window\n  - [0] AXWindow \"Doc\"\n    - [4] AXButton \"Save\"",
                "windows": windows.clone(),
                "elements": [
                    {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                    {"elementId": "4", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false}
                ],
                "truncated": false,
                "hasUnreadableElements": false,
                "focusedWindowId": window,
            }))
        }
        "takeWindowActivity" => Ok(json!([])),
        "screenshot" => Ok(json!({
            "mimeType": "image/png",
            "data": png,
            "pixelWidth": 2,
            "pixelHeight": 2,
            "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
            "windowId": params["windowId"],
            "coordinateSpace": "window-points",
        })),
        "click" | "show" | "activate" => {
            Ok(json!({"dispatched": true, "foregroundChanged": false}))
        }
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    }
}

fn preview_observe(preview: bool, screenshot: bool, authorized: bool) -> ScreenCommand {
    ScreenCommand::AppObserve {
        app: Some("app-1".to_owned()),
        window: Some("w1".to_owned()),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot,
        preview,
        max_elements: None,
        authorized_app_id: authorized.then(|| "com.apple.notes".to_owned()),
    }
}

#[tokio::test]
async fn a_denied_screen_recording_permission_never_captures_a_preview() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install};

    let helper = FakeHelper::start(preview_handler(vec![preview_window("w1", "Doc")], false)).await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    let (ready, permissions) = dsh.probe().await.unwrap();
    assert!(ready);
    assert!(permissions.iter().any(|permission| {
        permission.kind == "screen_recording" && permission.state == "denied"
    }));
    dsh.perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap();

    // An old Space neither asks for a preview nor authorizes the target.
    let crate::screen_backend::ScreenOutput::Observation { preview, .. } = dsh
        .perform("bot", &preview_observe(true, false, false))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(preview.is_none());

    let crate::screen_backend::ScreenOutput::Observation {
        preview, picture, ..
    } = dsh
        .perform("bot", &preview_observe(true, false, true))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(picture.is_none());
    assert!(preview.is_none(), "a denied TCC permission fails closed");
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "screenshot"),
        "no pixels were captured"
    );
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getCapabilities")
            .count(),
        1,
        "the permission probe is reused"
    );
}

#[tokio::test]
async fn a_failed_probe_clears_the_screen_recording_cache() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install};
    use std::sync::atomic::{AtomicBool, Ordering};

    let fail = std::sync::Arc::new(AtomicBool::new(false));
    let fail_for_handler = fail.clone();
    let base = preview_handler(vec![preview_window("w1", "Doc")], true);
    let helper = FakeHelper::start(move |method, params| {
        if method == "getCapabilities" && fail_for_handler.load(Ordering::SeqCst) {
            return Err(("HELPER_DOWN".to_owned(), "probe failed".to_owned()));
        }
        base(method, params)
    })
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.probe().await.unwrap();
    dsh.perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap();

    let crate::screen_backend::ScreenOutput::Observation { preview, .. } = dsh
        .perform("bot", &preview_observe(true, false, true))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(preview.is_some(), "a granted probe allows a preview");

    fail.store(true, Ordering::SeqCst);
    assert!(dsh.probe().await.is_err());
    let crate::screen_backend::ScreenOutput::Observation { preview, .. } = dsh
        .perform("bot", &preview_observe(true, false, true))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(
        preview.is_none(),
        "a failed probe clears the cached permission and fails closed"
    );
}

#[tokio::test]
async fn a_preview_reuses_the_model_capture_and_follows_a_successful_act() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install};
    use neha::computer::AppAction;

    let helper = FakeHelper::start(preview_handler(
        vec![preview_window("w1", "Doc"), preview_window("w2", "Other")],
        true,
    ))
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.probe().await.unwrap();
    dsh.perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap();

    // `preview: false` keeps the old Space's Model-only behavior.
    let crate::screen_backend::ScreenOutput::Observation { preview, .. } = dsh
        .perform("bot", &preview_observe(false, false, true))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(preview.is_none());
    assert!(
        !helper
            .requests()
            .iter()
            .any(|(method, _)| method == "screenshot")
    );

    let crate::screen_backend::ScreenOutput::Observation {
        text,
        picture,
        preview,
    } = dsh
        .perform("bot", &preview_observe(true, true, true))
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(text.contains("Screenshot: window w1"), "{text}");
    assert!(picture.is_some(), "the Model picture is unchanged");
    let preview = preview.expect("the same capture made a preview");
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
        1,
        "the model screenshot and preview share one native capture"
    );

    // A different window has its own throttle bucket, so this successful act
    // captures immediately and keeps the Model picture slot empty.
    let crate::screen_backend::ScreenOutput::Observation {
        text,
        picture,
        preview,
    } = dsh
        .perform(
            "bot",
            &ScreenCommand::AppAct {
                app: Some("app-1".to_owned()),
                window: Some("w2".to_owned()),
                action: AppAction::Activate,
                authorized_app_id: Some("com.apple.notes".to_owned()),
                allow_foreground: true,
                preview: true,
            },
        )
        .await
        .unwrap()
    else {
        panic!("a preview turns a successful act into an observation");
    };
    assert_eq!(text, "done");
    assert!(picture.is_none());
    let preview = preview.expect("a successful act carries its window preview");
    assert_eq!(preview.window_id, "w2");
    assert_eq!(preview.window_title.as_deref(), Some("Other"));
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "screenshot")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_preview_timeout_is_silent_and_keeps_the_helper_session_usable() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install, Platform};
    use neha::computer::{AppAction, AppMouseButton};

    let (helper, screenshot_gate) = FakeHelper::start_with_screenshot_gate(preview_handler(
        vec![preview_window("w1", "Doc")],
        true,
    ))
    .await;
    let mut config = ClientConfig::platform();
    config.platform = Platform::Windows;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        config,
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap();
    dsh.perform("bot", &preview_observe(false, false, true))
        .await
        .unwrap();

    let crate::screen_backend::ScreenOutput::Text(done) = dsh
        .perform(
            "bot",
            &ScreenCommand::AppAct {
                app: Some("app-1".to_owned()),
                window: Some("w1".to_owned()),
                action: AppAction::Click {
                    target: Some("@obs-1:e4".to_owned()),
                    x: None,
                    y: None,
                    relative: false,
                    button: AppMouseButton::Left,
                    count: 1,
                    modifiers: Vec::new(),
                },
                authorized_app_id: Some("com.apple.notes".to_owned()),
                allow_foreground: false,
                preview: true,
            },
        )
        .await
        .unwrap()
    else {
        panic!("a preview timeout must not fail the successful action");
    };
    assert_eq!(done, "done");
    assert_eq!(
        helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "screenshot")
            .count(),
        1
    );

    // Release the held screenshot reply after the preview deadline has expired
    // so the late frame lands deterministically on the socket before the next
    // request.
    screenshot_gate.release_and_wait_sent().await;

    // A best-effort preview timeout records the timed-out request id and skips
    // its late reply on the next request without dropping the SharedConnection
    // or wiping live handles, so a follow-up click against the same @obs-1
    // handle still works!
    let crate::screen_backend::ScreenOutput::Text(follow_up) = dsh
        .perform(
            "bot",
            &ScreenCommand::AppAct {
                app: Some("app-1".to_owned()),
                window: Some("w1".to_owned()),
                action: AppAction::Click {
                    target: Some("@obs-1:e4".to_owned()),
                    x: None,
                    y: None,
                    relative: false,
                    button: AppMouseButton::Left,
                    count: 1,
                    modifiers: Vec::new(),
                },
                authorized_app_id: Some("com.apple.notes".to_owned()),
                allow_foreground: false,
                preview: false,
            },
        )
        .await
        .unwrap()
    else {
        panic!("the same helper session must survive a best-effort preview timeout");
    };
    assert_eq!(follow_up, "done");
}

#[tokio::test]
async fn a_verified_dsh_cua_helper_is_preferred_over_agent_desktop() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install};
    use neha::computer::{AppAction, AppMouseButton};

    let window = serde_json::json!({
        "windowId": "w1",
        "appName": "Notes",
        "title": "Doc",
        "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        "isOnScreen": true,
        "onCurrentSpace": true,
    });
    let helper = FakeHelper::start(move |method, _params| match method {
        "getCapabilities" => Ok(serde_json::json!({
            "permissions": {"accessibility": true, "screenRecording": true},
            "sessionLocked": false,
        })),
        "listApps" => Ok(serde_json::json!([{
            "id": "app-id-1",
            "name": "Notes",
            "identity": "/Applications/Notes.app",
            "isRunning": true,
        }])),
        "getApp" => Ok(serde_json::json!({
            "appHandle": "h1",
            "name": "Notes",
            "bundleId": "com.apple.Notes",
            "running": true,
        })),
        "listWindows" => Ok(serde_json::json!([window])),
        "getState" => Ok(serde_json::json!({
            "appHandle": "h1",
            "windowId": "w1",
            "snapshotId": "snap-1",
            "tree": "AX scope=window\n  - [0] AXWindow \"Doc\"\n    - [2] AXButton \"Save\"",
            "windows": [window],
            "elements": [
                {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                {"elementId": "2", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false}
            ],
            "truncated": false,
            "hasUnreadableElements": false,
            "focusedWindowId": "w1",
        })),
        "takeWindowActivity" => Ok(serde_json::json!([])),
        "click" => Ok(serde_json::json!({"dispatched": true})),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    dsh.inject_test_connection(helper.connect().await).await;
    let mut screen = Fixture::new().screen();
    screen.dsh_cua = Some(std::sync::Arc::clone(&dsh));

    let (ready, permissions, driver) = screen.app_ready().await;
    assert!(ready);
    assert_eq!(driver, neha::computer::AppControlDriver::DshCua);
    assert!(
        permissions
            .iter()
            .any(|permission| permission.kind == "accessibility" && permission.state == "granted"),
        "{permissions:?}"
    );

    let crate::screen_backend::ScreenOutput::Text(windows) = screen
        .perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap()
    else {
        panic!("app_windows is text");
    };
    assert!(windows.contains("\"window_id\":\"w1\""), "{windows}");
    assert!(windows.contains("\"app\":\"app-1\""), "{windows}");
    let crate::screen_backend::ScreenOutput::Observation { text, picture, .. } = screen
        .perform(
            "bot",
            &ScreenCommand::AppObserve {
                app: Some("app-1".to_owned()),
                window: Some("w1".to_owned()),
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: None,
                authorized_app_id: None,
                preview: false,
            },
        )
        .await
        .unwrap()
    else {
        panic!("app_observe is an observation");
    };
    assert!(text.contains("snapshot: obs-1"), "{text}");
    assert!(text.contains("@obs-1:e2"), "{text}");
    assert!(picture.is_none());
    let crate::screen_backend::ScreenOutput::Text(done) = screen
        .perform(
            "bot",
            &ScreenCommand::AppAct {
                app: Some("app-1".to_owned()),
                window: Some("w1".to_owned()),
                action: AppAction::Click {
                    target: Some("@obs-1:e2".to_owned()),
                    x: None,
                    y: None,
                    relative: false,
                    button: AppMouseButton::Left,
                    count: 1,
                    modifiers: Vec::new(),
                },
                authorized_app_id: None,
                allow_foreground: false,
                preview: false,
            },
        )
        .await
        .unwrap()
    else {
        panic!("app_act is text");
    };
    assert_eq!(done, "done");
    assert!(
        helper
            .requests()
            .iter()
            .any(|(method, params)| method == "click" && params["elementId"] == "2")
    );
    screen.shutdown().await;
}

#[tokio::test]
async fn the_agent_desktop_fallback_maps_the_new_tools_to_its_supported_subset() {
    use neha::computer::{AppAction, AppMouseButton};
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();

    let crate::screen_backend::ScreenOutput::Text(observed) = screen
        .perform(
            "a",
            &ScreenCommand::AppObserve {
                app: None,
                window: Some("notes".into()),
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: None,
                authorized_app_id: None,
                preview: true,
            },
        )
        .await
        .unwrap()
    else {
        panic!("observe is text");
    };
    assert!(observed.contains("window: notes"), "{observed}");
    assert!(observed.contains("snapshot: obs-1"), "{observed}");
    assert!(observed.contains("@snap1:e1"), "{observed}");

    let click = |target: &str| ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::Click {
            target: Some(target.to_owned()),
            x: None,
            y: None,
            relative: false,
            button: AppMouseButton::Left,
            count: 1,
            modifiers: Vec::new(),
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: true,
    };
    let crate::screen_backend::ScreenOutput::Text(done) =
        screen.perform("a", &click("@obs-1:e1")).await.unwrap()
    else {
        panic!("click is text");
    };
    assert_eq!(done, "done");
    assert_eq!(
        screen.perform("a", &click("@obs-1:e9")).await.unwrap_err(),
        STALE
    );
    let type_action = ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::Type {
            target: Some("@obs-1:e1".into()),
            text: "hello".into(),
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    screen.perform("a", &type_action).await.unwrap();
    let set_value = ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::SetValue {
            target: "@obs-1:e1".into(),
            value: "value".into(),
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    screen.perform("a", &set_value).await.unwrap();
    let scroll = ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::Scroll {
            target: Some("@obs-1:e1".into()),
            x: None,
            y: None,
            relative: false,
            delta_x: 0,
            delta_y: 3,
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    screen.perform("a", &scroll).await.unwrap();
    let point_scroll = ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::Scroll {
            target: None,
            x: Some(1),
            y: Some(1),
            relative: false,
            delta_x: 0,
            delta_y: 1,
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    assert!(
        screen
            .perform("a", &point_scroll)
            .await
            .unwrap_err()
            .contains("legacy agent-desktop driver")
    );
    let wait = ScreenCommand::AppAct {
        app: None,
        window: None,
        action: AppAction::Wait { ms: 1 },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    let crate::screen_backend::ScreenOutput::Text(done) = screen.perform("a", &wait).await.unwrap()
    else {
        panic!("wait is text");
    };
    assert_eq!(done, "done");
    let key = ScreenCommand::AppAct {
        app: None,
        window: None,
        action: AppAction::Key {
            key: "s".into(),
            modifiers: vec![],
        },
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    };
    assert!(
        screen
            .perform("a", &key)
            .await
            .unwrap_err()
            .contains("legacy agent-desktop driver supports")
    );
    let actions = fs::read_to_string(fixture.install.join("delivered")).unwrap();
    assert!(actions.contains("click\n@snap1:e1\n"), "{actions}");
    assert!(
        actions.contains("type\n@snap1:e1\n--stdin\nhello"),
        "{actions}"
    );
    assert!(
        actions.contains("set-value\n@snap1:e1\n--stdin\nvalue"),
        "{actions}"
    );
    assert!(
        actions.contains("scroll\n@snap1:e1\n--direction\nup\n--amount\n3"),
        "{actions}"
    );

    // `app_windows` keeps its old keys and adds the readable app/window ids,
    // and the optional query filters them.
    let crate::screen_backend::ScreenOutput::Text(listed) = screen
        .perform(
            "a",
            &ScreenCommand::AppWindows {
                query: Some("fixture".into()),
            },
        )
        .await
        .unwrap()
    else {
        panic!("windows is text");
    };
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], "notes");
    assert_eq!(listed[0]["window_id"], "notes");
    assert_eq!(listed[0]["app"], "Fixture");
    let crate::screen_backend::ScreenOutput::Text(empty) = screen
        .perform(
            "a",
            &ScreenCommand::AppWindows {
                query: Some("no-such-window".into()),
            },
        )
        .await
        .unwrap()
    else {
        panic!("windows is text");
    };
    assert_eq!(empty, "[]");

    // Options the legacy driver cannot express are refused readably, and a
    // failed observation still expires the previous element refs.
    let error = screen
        .perform(
            "a",
            &ScreenCommand::AppObserve {
                app: None,
                window: Some("notes".into()),
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: true,
                max_elements: None,
                authorized_app_id: None,
                preview: false,
            },
        )
        .await
        .unwrap_err();
    assert!(error.contains("legacy agent-desktop driver"), "{error}");
    assert_eq!(
        screen.perform("a", &click("@obs-1:e1")).await.unwrap_err(),
        STALE
    );
}

#[tokio::test]
async fn a_dsh_permission_denial_falls_back_only_to_a_ready_agent_desktop() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install};

    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let helper = FakeHelper::start(|method, _params| match method {
        "getCapabilities" => Ok(serde_json::json!({
            "permissions": {"accessibility": false, "screenRecording": false},
        })),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    let mut screen = fixture.screen();
    screen.dsh_cua = Some(dsh);
    let (ready, permissions, driver) = screen.app_ready().await;
    // A macOS helper with a missing TCC permission keeps its own denied
    // permission surface instead of hiding it behind the legacy driver.
    assert!(!ready, "the denied DSH helper is not reported ready");
    assert_eq!(driver, neha::computer::AppControlDriver::DshCua);
    assert!(
        permissions.iter().any(|permission| {
            permission.kind == "accessibility" && permission.state == "denied"
        }),
        "{permissions:?}"
    );
    assert!(
        permissions
            .iter()
            .any(|permission| permission.kind == "screen_recording"),
        "the macOS permission guide keeps both TCC kinds: {permissions:?}"
    );

    // On a non-macOS platform (no TCC guidance) the ready legacy driver can
    // still cover a denied DSH helper.
    let windows_helper = FakeHelper::start(|method, _params| match method {
        "getCapabilities" => Ok(serde_json::json!({
            "permissions": {"accessibility": false, "screenRecording": false},
        })),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let mut windows_config = super::super::dsh_cua::ClientConfig::platform();
    windows_config.platform = super::super::dsh_cua::Platform::Windows;
    let windows_dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        windows_config,
    ));
    windows_dsh
        .inject_test_connection(windows_helper.connect().await)
        .await;
    let mut fallback_screen = fixture.screen();
    fallback_screen.dsh_cua = Some(windows_dsh);
    let (ready, permissions, driver) = fallback_screen.app_ready().await;
    assert!(
        ready,
        "the ready agent-desktop fallback keeps app control on Windows"
    );
    assert_eq!(driver, real_driver_agent_desktop());
    assert!(
        permissions.iter().any(|permission| {
            matches!(permission.kind.as_str(), "accessibility" | "atspi")
                && permission.state == "granted"
        }),
        "{permissions:?}"
    );
    let crate::screen_backend::ScreenOutput::Text(windows) = fallback_screen
        .perform("bot", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap()
    else {
        panic!("app_windows is text");
    };
    assert!(windows.contains("\"id\":\"notes\""), "{windows}");

    // Without a ready fallback the DSH driver stays reported with its denied
    // permission list, so the panel can offer the permission guide.
    fixture.status("1.4.1", "denied");
    let helper = FakeHelper::start(|method, _params| match method {
        "getCapabilities" => Ok(serde_json::json!({
            "permissions": {"accessibility": false, "screenRecording": false},
        })),
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    let mut screen = fixture.screen();
    screen.dsh_cua = Some(dsh);
    let (ready, permissions, driver) = screen.app_ready().await;
    assert!(!ready);
    assert_eq!(driver, neha::computer::AppControlDriver::DshCua);
    assert!(
        permissions
            .iter()
            .any(|permission| permission.kind == "accessibility" && permission.state == "denied"),
        "{permissions:?}"
    );
}

#[tokio::test]
async fn the_agent_desktop_observe_without_refs_uses_the_latest_window() {
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();
    let observe = |app: Option<&str>, window: Option<&str>| ScreenCommand::AppObserve {
        app: app.map(ToOwned::to_owned),
        window: window.map(ToOwned::to_owned),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: None,
        authorized_app_id: None,
        preview: false,
    };
    let crate::screen_backend::ScreenOutput::Text(first) = screen
        .perform("a", &observe(None, Some("notes")))
        .await
        .unwrap()
    else {
        panic!("observe is text");
    };
    assert!(first.contains("snapshot: obs-1"), "{first}");
    let crate::screen_backend::ScreenOutput::Text(trailing) =
        screen.perform("a", &observe(None, None)).await.unwrap()
    else {
        panic!("observe is text");
    };
    assert!(trailing.contains("window: notes"), "{trailing}");
    assert!(trailing.contains("snapshot: obs-2"), "{trailing}");
}

#[tokio::test]
async fn a_local_permission_guide_maps_kinds_and_requires_the_dsh_helper() {
    use super::super::dsh_cua::test_support::FakeHelper;
    use super::super::dsh_cua::{ClientConfig, DshCua, Install, Platform};

    let helper = FakeHelper::start(|method, _params| match method {
        "getCapabilities" => Ok(serde_json::json!({
            "permissions": {"accessibility": true, "screenRecording": true},
        })),
        "requestPermission" | "openPermissionSettings" => {
            Ok(serde_json::json!({"permissions": {"accessibility": true, "screenRecording": true}}))
        }
        _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
    })
    .await;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        ClientConfig::platform(),
    ));
    dsh.inject_test_connection(helper.connect().await).await;
    let mut screen = Fixture::new().screen();
    screen.dsh_cua = Some(dsh);

    let guide = screen
        .request_permission("accessibility", false)
        .await
        .unwrap();
    assert!(guide.is_empty(), "{guide}");
    let settings = screen
        .request_permission("screen_recording", true)
        .await
        .unwrap();
    assert!(settings.is_empty(), "{settings}");
    let unsupported = screen.request_permission("atspi", false).await.unwrap_err();
    assert!(
        unsupported.contains("unsupported permission"),
        "{unsupported}"
    );

    let requests = helper.requests();
    let request = requests
        .iter()
        .find(|(method, _)| method == "requestPermission")
        .expect("requestPermission sent");
    assert_eq!(request.1["permission"], "accessibility");
    for key in [
        "settingsMessage",
        "instruction",
        "backLabel",
        "finderLabel",
        "unavailableMessage",
    ] {
        assert!(
            request
                .1
                .get(key)
                .and_then(serde_json::Value::as_str)
                .is_some(),
            "the guide carries {key}: {}",
            request.1
        );
    }
    assert_eq!(request.1["pollIntervalMs"], 1000);
    let open = requests
        .iter()
        .find(|(method, _)| method == "openPermissionSettings")
        .expect("openPermissionSettings sent");
    assert_eq!(open.1["permission"], "screenRecording");
    assert!(
        open.1
            .get("settingsMessage")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );

    // The agent-desktop-only Computer explains that it has no guide.
    let error = Fixture::new()
        .screen()
        .request_permission("accessibility", false)
        .await
        .unwrap_err();
    assert!(error.contains("no DSH CUA helper"), "{error}");

    // Windows has no macOS permission switches; it points at the session.
    let mut windows = ClientConfig::platform();
    windows.platform = Platform::Windows;
    let dsh = std::sync::Arc::new(DshCua::new(
        Install::new(PathBuf::from("/nonexistent-dsh-install")),
        windows,
    ));
    let mut screen = Fixture::new().screen();
    screen.dsh_cua = Some(dsh);
    let error = screen
        .request_permission("accessibility", false)
        .await
        .unwrap_err();
    assert!(error.contains("Windows desktop access"), "{error}");
}

#[tokio::test]
async fn app_windows_reports_canonical_ids_and_hides_credential_apps() {
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();
    let crate::screen_backend::ScreenOutput::Text(listed) = screen
        .perform("a", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap()
    else {
        panic!("windows is text");
    };
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["canonical_app_id"], "name:fixture");

    // A password manager is never listed and never snapshotted or observed.
    let protected = Fixture::new();
    protected.named_window("vault", "1Password", 1, "first", "snap1");
    let screen = protected.screen();
    let crate::screen_backend::ScreenOutput::Text(listed) = screen
        .perform("a", &ScreenCommand::AppWindows { query: None })
        .await
        .unwrap()
    else {
        panic!("windows is text");
    };
    assert_eq!(listed, "[]");
    let observe = |app: Option<&str>, window: Option<&str>| ScreenCommand::AppObserve {
        app: app.map(ToOwned::to_owned),
        window: window.map(ToOwned::to_owned),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: None,
        authorized_app_id: None,
        preview: false,
    };
    let by_window = screen
        .perform("a", &observe(None, Some("vault")))
        .await
        .unwrap_err();
    assert!(by_window.starts_with("PROTECTED_APP: "), "{by_window}");
    let by_app = screen
        .perform("a", &observe(Some("1Password"), None))
        .await
        .unwrap_err();
    assert!(by_app.starts_with("PROTECTED_APP: "), "{by_app}");
}

#[tokio::test]
async fn the_space_authorized_identity_is_rechecked_before_agent_desktop_actions() {
    use neha::computer::{AppAction, AppMouseButton};
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();
    let observe = |authorized: Option<&str>| ScreenCommand::AppObserve {
        app: None,
        window: Some("notes".into()),
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        max_elements: None,
        authorized_app_id: authorized.map(ToOwned::to_owned),
        preview: false,
    };
    let error = screen
        .perform("a", &observe(Some("name:other")))
        .await
        .unwrap_err();
    assert!(error.starts_with("APP_NOT_AUTHORIZED: "), "{error}");
    screen
        .perform("a", &observe(Some("name:fixture")))
        .await
        .unwrap();
    let click = |authorized: Option<&str>, target: &str| ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: AppAction::Click {
            target: Some(target.to_owned()),
            x: None,
            y: None,
            relative: false,
            button: AppMouseButton::Left,
            count: 1,
            modifiers: Vec::new(),
        },
        authorized_app_id: authorized.map(ToOwned::to_owned),
        allow_foreground: false,
        preview: false,
    };
    let error = screen
        .perform("a", &click(Some("name:other"), "@obs-1:e1"))
        .await
        .unwrap_err();
    assert!(error.starts_with("APP_NOT_AUTHORIZED: "), "{error}");
    screen
        .perform("a", &click(Some("name:fixture"), "@obs-1:e1"))
        .await
        .unwrap();
    let secret = |authorized: Option<&str>| ScreenCommand::AppTypeSecret {
        target: "@obs-1:e1".into(),
        text: "hunter2".into(),
        authorized_app_id: authorized.map(ToOwned::to_owned),
    };
    let error = screen
        .perform("a", &secret(Some("name:other")))
        .await
        .unwrap_err();
    assert!(error.starts_with("APP_NOT_AUTHORIZED: "), "{error}");
    screen
        .perform("a", &secret(Some("name:fixture")))
        .await
        .unwrap();
    // Without the Space's authorization field the old behavior is unchanged.
    screen.perform("a", &observe(None)).await.unwrap();
    screen
        .perform("a", &click(None, "@obs-2:e1"))
        .await
        .unwrap();
}

#[tokio::test]
async fn protected_credential_apps_are_refused_before_reading_the_desktop() {
    use neha::computer::AppAction;
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();
    // Simulate an observation recorded before the application was recognized
    // as a credential app: the stored identity still refuses input.
    {
        let mut all = screen.agent_observations.lock().await;
        let state = all.entry("a".to_owned()).or_default();
        state.next_obs = 1;
        state.entries.insert(
            "obs-1".to_owned(),
            AgentObservation {
                snapshot_id: "snap1".into(),
                window_id: "notes".into(),
                app_name: "1Password".into(),
            },
        );
    }
    let error = screen
        .perform(
            "a",
            &ScreenCommand::AppAct {
                app: None,
                window: Some("notes".into()),
                action: AppAction::Click {
                    target: Some("@obs-1:e1".into()),
                    x: None,
                    y: None,
                    relative: false,
                    button: neha::computer::AppMouseButton::Left,
                    count: 1,
                    modifiers: Vec::new(),
                },
                authorized_app_id: None,
                allow_foreground: false,
                preview: false,
            },
        )
        .await
        .unwrap_err();
    assert!(error.starts_with("PROTECTED_APP: "), "{error}");
    let error = screen
        .perform(
            "a",
            &ScreenCommand::AppTypeSecret {
                target: "@obs-1:e1".into(),
                text: "hunter2".into(),
                authorized_app_id: None,
            },
        )
        .await
        .unwrap_err();
    assert!(error.starts_with("PROTECTED_APP: "), "{error}");
    assert!(
        !fixture.install.join("delivered").exists(),
        "nothing reached the desktop driver"
    );
}

#[tokio::test]
async fn foreground_activation_requires_the_space_foreground_consent() {
    let fixture = Fixture::new();
    fixture.window("notes", 1, "first", "snap1");
    let screen = fixture.screen();
    let activate = |authorized: Option<&str>, allow_foreground: bool| ScreenCommand::AppAct {
        app: None,
        window: Some("notes".into()),
        action: neha::computer::AppAction::Activate,
        authorized_app_id: authorized.map(ToOwned::to_owned),
        allow_foreground,
        preview: false,
    };
    let error = screen
        .perform("a", &activate(Some("name:fixture"), false))
        .await
        .unwrap_err();
    assert!(error.starts_with("FOREGROUND_NOT_ALLOWED: "), "{error}");
    let unsupported = screen
        .perform("a", &activate(Some("name:fixture"), true))
        .await
        .unwrap_err();
    assert!(
        unsupported.contains("legacy agent-desktop driver supports"),
        "{unsupported}"
    );
    // Without a Space authorization field the old unsupported answer stays.
    let unsupported = screen
        .perform("a", &activate(None, false))
        .await
        .unwrap_err();
    assert!(
        unsupported.contains("legacy agent-desktop driver supports"),
        "{unsupported}"
    );
}
