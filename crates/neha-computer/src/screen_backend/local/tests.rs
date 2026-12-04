//! No real desktop is opened. A script replays the v1.4.0 JSON contract and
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
        let install = root.path().join("agent-desktop/1.4.0");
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
        fixture.status("1.4.0", "granted");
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
    fixture.status("1.4.0", "denied");
    let (ready, reported) = screen.probe().await;
    assert!(!ready);
    assert_eq!(reported[0].state, "denied");
    assert_eq!(screen.permissions().await, reported);
    assert!(
        screen
            .perform_app("bot", &ScreenCommand::AppWindows)
            .await
            .unwrap_err()
            .contains("permission")
    );
    fixture.status("1.3.1", "granted");
    assert!(!screen.probe().await.0);
    fixture.status("1.4.0", "granted");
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
        .perform_app("a", &ScreenCommand::AppWindows)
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
    fixture.status("1.4.0", "denied");
    assert!(screen.perform_app("a", &snapshot("notes")).await.is_err());
    fixture.status("1.4.0", "granted");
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
