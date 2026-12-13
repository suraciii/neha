//! Application snapshots and their short-lived, Bot-scoped action targets.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use sysinfo::Pid;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tempfile::TempDir;
use tokio::sync::Mutex;

use super::{PlatformPermission, ScreenCommand, ScreenOutput, cli};

const STALE: &str = "stale target: list windows and take a fresh snapshot";
const SELF: &str = "refused: target belongs to Neha or its ownership cannot be verified";

#[cfg(any(windows, test))]
mod process_tree;

#[derive(Deserialize, Serialize, Clone)]
struct Window {
    id: String,
    title: String,
    app_name: String,
    pid: u32,
    process_instance: Option<String>,
    accessible: bool,
}
impl Window {
    fn same(&self, other: &Self) -> bool {
        self.id == other.id
            && self.pid == other.pid
            && self.process_instance == other.process_instance
    }
}

struct Snapshot {
    home: TempDir,
    window: Window,
    targets: HashSet<String>,
}

/// One Local channel owns private ref stores. Dropping the channel invalidates its refs.
#[derive(Default)]
pub struct LocalApps {
    installation: Option<(PathBuf, TempDir)>,
    snapshots: Mutex<HashMap<String, Snapshot>>,
}

impl LocalApps {
    /// Opens the fixed installation under the daemon's hidden configuration directory.
    #[must_use]
    pub fn new(config: &Path) -> Self {
        let binary = config
            .join("agent-desktop")
            .join(cli::VERSION)
            .join(format!("agent-desktop{}", std::env::consts::EXE_SUFFIX));
        let installation = binary
            .is_absolute()
            .then_some(binary)
            .filter(|p| p.is_file())
            .and_then(|binary| private_home(config).ok().map(|home| (binary, home)));
        Self {
            installation,
            ..Self::default()
        }
    }

    fn paths(&self) -> Result<(&Path, &Path), String> {
        self.installation
            .as_ref()
            .map(|(binary, home)| (binary.as_path(), home.path()))
            .ok_or_else(|| "unsupported: verified agent-desktop 1.4.0 is unavailable".into())
    }

    async fn status(&self) -> Result<Value, String> {
        let (binary, home) = self.paths()?;
        cli::verify_installation(binary).await?;
        let status = cli::call(binary, home, &["status"], None).await?;
        if status["version"] != cli::VERSION || status["platform"] != std::env::consts::OS {
            return Err("unsupported: desktop driver version or platform mismatch".into());
        }
        Ok(status)
    }

    /// Reads the platform's readiness and permission observations from the same status command.
    pub async fn probe(&self) -> (bool, Vec<PlatformPermission>) {
        let status = self.status().await.unwrap_or_default();
        let ready = ready(&status);
        let permissions = if cfg!(windows) && !ready {
            vec![]
        } else {
            permissions(&status["permissions"])
        };
        (ready, permissions)
    }

    async fn windows(&self) -> Result<Vec<Window>, String> {
        let (binary, home) = self.paths()?;
        let data = cli::call(binary, home, &["list-windows"], None).await?;
        serde_json::from_value(data).map_err(|_| "invalid window inventory".into())
    }

    async fn window(&self, id: &str) -> Result<Window, String> {
        let windows = self.windows().await?;
        let mut matching = windows.into_iter().filter(|w| w.id == id);
        let window = matching.next().ok_or(STALE)?;
        if matching.next().is_some() || !targetable(&window, &processes()) {
            return Err(SELF.into());
        }
        Ok(window)
    }

    async fn perform_app(&self, bot: &str, command: &ScreenCommand) -> Result<Value, String> {
        if !command.is_app() {
            return Err("unsupported: Local input requires a snapshot target".into());
        }
        // Serialize replacement with uses of the prior generation. Invalidate
        // it before any operation that could fail or be cancelled.
        let mut replacing = if matches!(command, ScreenCommand::AppSnapshot { .. }) {
            let mut snapshots = self.snapshots.lock().await;
            snapshots.remove(bot);
            Some(snapshots)
        } else {
            None
        };
        let (binary, home) = self.paths()?;
        if !ready(&self.status().await?) {
            return Err("permission denied or accessibility service unavailable".into());
        }
        match command {
            ScreenCommand::AppWindows => {
                let mut windows = self.windows().await?;
                let processes = processes();
                windows.retain(|w| targetable(w, &processes));
                serde_json::to_value(windows).map_err(|e| e.to_string())
            }
            ScreenCommand::AppSnapshot { window } => {
                let snapshots = replacing.as_mut().expect("snapshot replacement guard");
                let owner = self.window(window).await?;
                let private = private_home(home).map_err(|e| e.to_string())?;
                let data = cli::call(
                    binary,
                    private.path(),
                    &["snapshot", "--window-id", window, "-i"],
                    None,
                )
                .await?;
                if data.pointer("/window/id").and_then(Value::as_str) != Some(window)
                    || !owner.same(&self.window(window).await?)
                {
                    return Err(STALE.into());
                }
                let id = data["snapshot_id"]
                    .as_str()
                    .filter(|s| {
                        (3..=64).contains(&s.len())
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
                    .ok_or(STALE)?;
                // The public tree names refs but omits their process identities. Read the
                // pinned driver's own map in this fresh private namespace before issuing any.
                let map: RefMap = serde_json::from_slice(
                    &tokio::fs::read(
                        private
                            .path()
                            .join("snapshots")
                            .join(id)
                            .join("refmap.json"),
                    )
                    .await
                    .map_err(|_| STALE)?,
                )
                .map_err(|_| STALE)?;
                let mut targets = HashSet::new();
                for (key, entry) in map.inner {
                    if entry.pid != owner.pid
                        || Some(entry.process_instance) != owner.process_instance
                        || entry.source_window_id != owner.id
                    {
                        return Err(STALE.into());
                    }
                    let n = key
                        .strip_prefix("@e")
                        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                        .ok_or(STALE)?;
                    targets.insert(format!("@{id}:e{n}"));
                }
                snapshots.insert(
                    bot.into(),
                    Snapshot {
                        home: private,
                        window: owner,
                        targets,
                    },
                );
                Ok(data)
            }
            command => {
                let amount_string;
                let (target, args, text) = match command {
                    ScreenCommand::AppClick { target } => {
                        (target, vec!["click", target.as_str()], None)
                    }
                    ScreenCommand::AppType { target, text }
                    | ScreenCommand::AppTypeSecret { target, text } => {
                        (target, vec!["type", target, "--stdin"], Some(text.as_str()))
                    }
                    ScreenCommand::AppSetValue { target, value } => (
                        target,
                        vec!["set-value", target, "--stdin"],
                        Some(value.as_str()),
                    ),
                    ScreenCommand::AppScroll {
                        target,
                        direction,
                        amount,
                    } if (1..=10).contains(amount) => {
                        use crate::screen_driver::ScrollDirection::*;
                        amount_string = amount.to_string();
                        let direction = match direction {
                            Up => "up",
                            Down => "down",
                            Left => "left",
                            Right => "right",
                        };
                        (
                            target,
                            vec![
                                "scroll",
                                target,
                                "--direction",
                                direction,
                                "--amount",
                                &amount_string,
                            ],
                            None,
                        )
                    }
                    _ => return Err("unsupported Local action".into()),
                };
                let snapshots = self.snapshots.lock().await;
                let snap = snapshots
                    .get(bot)
                    .filter(|s| s.targets.contains(target))
                    .ok_or(STALE)?;
                if !snap.window.same(&self.window(&snap.window.id).await?) {
                    return Err(STALE.into());
                }
                let output = cli::call(binary, snap.home.path(), &args, text).await?;
                if matches!(command, ScreenCommand::AppTypeSecret { .. }) {
                    Ok("done".into())
                } else {
                    Ok(output)
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct RefMap {
    inner: HashMap<String, Entry>,
}

fn private_home(parent: &Path) -> std::io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.prefix("app-control-").tempdir_in(parent)
}
#[derive(Deserialize)]
struct Entry {
    pid: u32,
    process_instance: String,
    source_window_id: String,
}

fn ready(status: &Value) -> bool {
    status
        .pointer("/permissions/accessibility/state")
        .and_then(Value::as_str)
        == Some("granted")
        && status["supported_surfaces"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v == "window"))
}
fn permissions(report: &Value) -> Vec<PlatformPermission> {
    let kinds: &[(&str, &str)] = if cfg!(target_os = "macos") {
        &[
            ("accessibility", "accessibility"),
            ("screen_recording", "screen_recording"),
        ]
    } else if cfg!(target_os = "linux") {
        &[("atspi", "accessibility"), ("portal_screencast", "")]
    } else if cfg!(windows) {
        &[("accessibility", "accessibility")]
    } else {
        &[]
    };
    // P3-1 reported no Windows permissions when there was no app backend.
    if cfg!(windows) && report["accessibility"]["state"] != "granted" {
        return vec![];
    }
    kinds
        .iter()
        .map(|&(kind, key)| PlatformPermission {
            kind: kind.into(),
            state: match (kind, report[key]["state"].as_str()) {
                #[cfg(target_os = "macos")]
                ("screen_recording", _) => super::macos::permission(),
                #[cfg(target_os = "macos")]
                ("accessibility", _) => super::macos::accessibility_permission(),
                (_, Some("granted")) => "granted",
                (_, Some("denied")) => "denied",
                _ => "unknown",
            }
            .into(),
        })
        .collect()
}
struct Processes {
    system: System,
    #[cfg(windows)]
    snapshot_start: u64,
}

fn processes() -> Processes {
    #[cfg(windows)]
    let snapshot_start = process_tree::snapshot_start();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    Processes {
        system,
        #[cfg(windows)]
        snapshot_start,
    }
}
fn targetable(window: &Window, system: &Processes) -> bool {
    if !window.accessible
        || window.process_instance.as_deref().is_none_or(str::is_empty)
        || window.id.is_empty()
        || window.id.starts_with('-')
    {
        return false;
    }
    pid_is_targetable(window.pid, system)
}

pub(super) fn verify_input_pid(pid: u32) -> Result<(), String> {
    pid_is_targetable(pid, &processes())
        .then_some(())
        .ok_or_else(|| SELF.into())
}

fn pid_is_targetable(pid: u32, processes: &Processes) -> bool {
    let desktop = std::env::var("NEHA_DESKTOP_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    #[cfg(windows)]
    return process_tree::targetable(pid, desktop, processes);
    #[cfg(not(windows))]
    unix_pid_is_targetable(pid, desktop, &processes.system)
}

fn protected_name(name: &str) -> bool {
    name.is_empty() || name.starts_with("neha") || name.starts_with("electron")
}

#[cfg(not(windows))]
fn unix_pid_is_targetable(mut pid: u32, desktop: Option<u32>, system: &System) -> bool {
    let mut seen = HashSet::new();
    while seen.insert(pid) {
        if pid == std::process::id() || Some(pid) == desktop {
            return false;
        }
        let Some(process) = system.process(Pid::from_u32(pid)) else {
            return false;
        };
        let name = process.name().to_string_lossy().to_ascii_lowercase();
        if protected_name(&name) {
            return false;
        }
        match process.parent().map(Pid::as_u32) {
            _ if pid == 1 => return true,
            Some(parent) if parent != 0 => pid = parent,
            _ => return false,
        }
    }
    false
}

impl LocalApps {
    /// Returns the current app accessibility permissions for the live connection.
    pub async fn permissions(&self) -> Vec<PlatformPermission> {
        self.probe().await.1
    }
    /// Performs one Bot action against its latest snapshot.
    pub async fn perform(
        &self,
        bot: &str,
        command: &ScreenCommand,
    ) -> Result<ScreenOutput, String> {
        self.perform_app(bot, command)
            .await
            .map(|v| ScreenOutput::Text(v.to_string()))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(test)]
mod protected_input {
    use super::verify_input_pid;

    #[test]
    fn the_daemon_and_its_live_child_are_protected() {
        assert!(verify_input_pid(std::process::id()).is_err());
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/d", "/q"]);
            command
        } else {
            std::process::Command::new("cat")
        };
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let result = verify_input_pid(child.id());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod platform_permissions {
    #[tokio::test]
    async fn local_apps_reports_only_its_platform_permissions() {
        let permissions = super::LocalApps::default().permissions().await;
        let kinds: &[&str] = if cfg!(target_os = "linux") {
            &["atspi", "portal_screencast"]
        } else if cfg!(target_os = "macos") {
            &["accessibility", "screen_recording"]
        } else {
            &[]
        };
        assert_eq!(
            permissions
                .iter()
                .map(|permission| permission.kind.as_str())
                .collect::<Vec<_>>(),
            kinds
        );
        for permission in permissions {
            if matches!(
                permission.kind.as_str(),
                "accessibility" | "screen_recording"
            ) {
                assert!(matches!(permission.state.as_str(), "granted" | "denied"));
            } else {
                assert_eq!(permission.state, "unknown");
            }
        }
    }
}
