//! Application snapshots and their short-lived, Bot-scoped action targets.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(all(not(windows), not(any(target_os = "linux", target_os = "macos"))))]
use sysinfo::Pid;
#[cfg(any(windows, not(any(target_os = "linux", target_os = "macos"))))]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tempfile::TempDir;
use tokio::sync::Mutex;

use super::{PlatformPermission, ScreenCommand, ScreenOutput, cli};
use neha::computer::AppControlDriver;

const STALE: &str = "stale target: list windows and take a fresh snapshot";
const SELF: &str = "refused: target belongs to Neha or its ownership cannot be verified";

#[cfg(any(windows, test))]
mod process_tree;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_process;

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
pub struct LocalApps {
    installation: Option<(PathBuf, TempDir)>,
    dsh_cua: Option<std::sync::Arc<super::dsh_cua::DshCua>>,
    dsh_state: Mutex<Option<Result<(), String>>>,
    snapshots: Mutex<HashMap<String, Snapshot>>,
    agent_observations: Mutex<HashMap<String, AgentObservations>>,
}

impl Default for LocalApps {
    fn default() -> Self {
        Self {
            installation: None,
            dsh_cua: None,
            dsh_state: Mutex::new(None),
            snapshots: Mutex::new(HashMap::new()),
            agent_observations: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Default)]
struct AgentObservations {
    next_obs: u64,
    entries: HashMap<String, AgentObservation>,
}

struct AgentObservation {
    snapshot_id: String,
    window_id: String,
    app_name: String,
}

impl AgentObservations {
    fn latest_window(&self) -> Option<String> {
        self.entries
            .iter()
            .max_by_key(|(token, _)| {
                token
                    .strip_prefix("obs-")
                    .and_then(|number| number.parse::<u64>().ok())
                    .unwrap_or(0)
            })
            .map(|(_, observation)| observation.window_id.clone())
    }
}

enum AgentCommand<'a> {
    Click,
    Type(&'a str),
    TypeSecret(&'a str),
    SetValue(&'a str),
    Scroll {
        direction: crate::screen_driver::ScrollDirection,
        amount: u8,
    },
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
        // The pinned DSH CUA helper takes precedence on the platforms it
        // covers. Tests on other Unix hosts may also present a fake
        // installation to exercise fallback and verification.
        let dsh_cua = if super::dsh_cua::supported_platform() || cfg!(test) {
            let root = super::dsh_cua::install_root(config);
            root.is_dir().then(|| {
                std::sync::Arc::new(super::dsh_cua::DshCua::new(
                    super::dsh_cua::Install::new(root),
                    super::dsh_cua::ClientConfig::platform(),
                ))
            })
        } else {
            None
        };
        Self {
            installation,
            dsh_cua,
            ..Self::default()
        }
    }

    fn paths(&self) -> Result<(&Path, &Path), String> {
        self.installation
            .as_ref()
            .map(|(binary, home)| (binary.as_path(), home.path()))
            .ok_or_else(|| "unsupported: verified agent-desktop 1.4.1 is unavailable".into())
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

    /// Reads readiness, permission observations, and the active
    /// application-control driver for this Local Computer.
    ///
    /// A verified DSH CUA helper is preferred; a missing, damaged, or
    /// unreachable helper falls back to the pinned `agent-desktop` CLI (and
    /// reports `none` when neither driver is usable).
    pub async fn app_ready(&self) -> (bool, Vec<PlatformPermission>, AppControlDriver) {
        if let Some(dsh) = &self.dsh_cua {
            match dsh.probe().await {
                Ok((true, permissions)) => {
                    *self.dsh_state.lock().await = Some(Ok(()));
                    return (true, permissions, AppControlDriver::DshCua);
                }
                Ok((false, dsh_permissions)) => {
                    // The helper is reachable but one of its required
                    // permissions is denied. The pinned agent-desktop CLI
                    // needs an independent OS grant, so if it is installed
                    // and ready keep application control working through the
                    // fallback. Otherwise keep the DSH driver and its denied
                    // permission list so the Computer panel can offer the
                    // permission guide; a later refresh or reconnect returns
                    // to DSH once the permission is granted.
                    //
                    // On macOS the DSH helper reports the operating system's
                    // Accessibility and Screen Recording states directly; the
                    // legacy CLI needs the same grants, so falling back there
                    // would hide the permission guide and claim the Computer
                    // is ready. Keep the DSH driver and its denied permissions
                    // visible instead.
                    let tcc_permissions = dsh.platform() == super::dsh_cua::Platform::MacOs
                        && dsh_permissions
                            .iter()
                            .any(|permission| permission.state != "granted");
                    if tcc_permissions {
                        *self.dsh_state.lock().await = Some(Ok(()));
                        return (false, dsh_permissions, AppControlDriver::DshCua);
                    }
                    let agent_ready = if self.installation.is_some() {
                        let status = self.status().await.unwrap_or_default();
                        ready(&status).then(|| permissions(&status["permissions"]))
                    } else {
                        None
                    };
                    if let Some(agent_permissions) = agent_ready {
                        *self.dsh_state.lock().await = Some(Err(
                            "the DSH CUA helper is waiting for a missing permission; using the ready agent-desktop fallback"
                                .to_owned(),
                        ));
                        return (true, agent_permissions, AppControlDriver::AgentDesktop);
                    }
                    *self.dsh_state.lock().await = Some(Ok(()));
                    return (false, dsh_permissions, AppControlDriver::DshCua);
                }
                Err(error) => {
                    let mut state = self.dsh_state.lock().await;
                    let first = !matches!(*state, Some(Err(_)));
                    *state = Some(Err(error.clone()));
                    drop(state);
                    if first {
                        tracing::warn!(
                            target: "neha::computer::dsh_cua",
                            error = %error,
                            "the DSH CUA helper is unavailable; falling back to agent-desktop when installed"
                        );
                    }
                }
            }
        }
        let status = self.status().await.unwrap_or_default();
        let ready = ready(&status);
        let permissions = if cfg!(windows) && !ready {
            vec![]
        } else {
            permissions(&status["permissions"])
        };
        let driver = if self.installation.is_some() {
            AppControlDriver::AgentDesktop
        } else {
            AppControlDriver::None
        };
        (ready, permissions, driver)
    }

    /// Reads the platform's readiness and permission observations from the same status command.
    pub async fn probe(&self) -> (bool, Vec<PlatformPermission>) {
        let (ready, permissions, _) = self.app_ready().await;
        (ready, permissions)
    }

    async fn dsh_for_action(&self) -> Option<&super::dsh_cua::DshCua> {
        let dsh = self.dsh_cua.as_ref()?;
        let cached = self.dsh_state.lock().await.clone();
        match cached {
            Some(Ok(())) => Some(dsh.as_ref()),
            // A probe failure can be transient (the helper service is still
            // starting, or a permission prompt is pending). Re-probe on the
            // next action instead of locking this Computer out of DSH for the
            // rest of the daemon's life.
            Some(Err(_)) | None => {
                let probe = dsh.probe().await;
                match probe {
                    Ok((true, _)) => {
                        *self.dsh_state.lock().await = Some(Ok(()));
                        Some(dsh.as_ref())
                    }
                    Ok((false, permissions)) => {
                        if dsh.platform() == super::dsh_cua::Platform::MacOs
                            && permissions
                                .iter()
                                .any(|permission| permission.state != "granted")
                        {
                            // Keep dispatching to DSH so the helper's own
                            // PERMISSION_DENIED surface reaches the caller
                            // instead of hiding it behind the legacy driver.
                            *self.dsh_state.lock().await = Some(Ok(()));
                            return Some(dsh.as_ref());
                        }
                        let agent_ready = if self.installation.is_some() {
                            let status = self.status().await.unwrap_or_default();
                            ready(&status)
                        } else {
                            false
                        };
                        if agent_ready {
                            *self.dsh_state.lock().await = Some(Err(
                                "the DSH CUA helper is waiting for a missing permission; using the ready agent-desktop fallback"
                                    .to_owned(),
                            ));
                            None
                        } else {
                            *self.dsh_state.lock().await = Some(Ok(()));
                            Some(dsh.as_ref())
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::computer::dsh_cua",
                            error = %error,
                            "the DSH CUA helper probe failed; using agent-desktop fallback when available"
                        );
                        *self.dsh_state.lock().await = Some(Err(error.clone()));
                        None
                    }
                }
            }
        }
    }

    async fn all_windows(&self) -> Result<Vec<Window>, String> {
        let (binary, home) = self.paths()?;
        let data = cli::call(binary, home, &["list-windows"], None).await?;
        serde_json::from_value(data).map_err(|_| "invalid window inventory".into())
    }

    async fn windows(&self) -> Result<Vec<Window>, String> {
        Ok(self
            .all_windows()
            .await?
            .into_iter()
            .filter(|window| {
                neha::computer::protected_credential_app(None, None, &window.app_name).is_none()
            })
            .collect())
    }

    /// Verifies one window's application against the credential-app protection
    /// rule and the Space's authorized identity, returning its display name.
    async fn authorize_window(
        &self,
        window_id: &str,
        authorized_app_id: Option<&str>,
    ) -> Result<String, String> {
        let windows = self.all_windows().await?;
        let Some(window) = windows.iter().find(|window| window.id == window_id) else {
            return Err(STALE.into());
        };
        if let Some(refusal) = protected_credential_refusal(&window.app_name) {
            return Err(refusal);
        }
        verify_authorized_app(&window.app_name, authorized_app_id)?;
        Ok(window.app_name.clone())
    }

    /// Returns the application name of the window one observed element target
    /// belongs to.
    async fn observation_app_name(&self, bot: &str, target: &str) -> Option<String> {
        let rest = target.strip_prefix('@')?;
        let (scope, _) = rest.split_once(':')?;
        if scope.starts_with("obs-") {
            let observations = self.agent_observations.lock().await;
            return observations
                .get(bot)
                .and_then(|state| state.entries.get(scope))
                .map(|entry| entry.app_name.clone());
        }
        let snapshots = self.snapshots.lock().await;
        snapshots
            .get(bot)
            .filter(|snapshot| snapshot.targets.contains(target))
            .map(|snapshot| snapshot.window.app_name.clone())
    }

    /// Verifies one element target's application against the protection rule
    /// and the Space's authorized identity.
    async fn authorize_target(
        &self,
        bot: &str,
        target: &str,
        authorized_app_id: Option<&str>,
    ) -> Result<(), String> {
        let Some(app_name) = self.observation_app_name(bot, target).await else {
            return Ok(());
        };
        if let Some(refusal) = protected_credential_refusal(&app_name) {
            return Err(refusal);
        }
        verify_authorized_app(&app_name, authorized_app_id)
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

    async fn take_snapshot(&self, bot: &str, window: &str) -> Result<Value, String> {
        // Invalidate the previous generation before any operation that could
        // fail or be cancelled.
        {
            let mut snapshots = self.snapshots.lock().await;
            snapshots.remove(bot);
        }
        {
            let mut observations = self.agent_observations.lock().await;
            if let Some(state) = observations.get_mut(bot) {
                state.entries.clear();
            }
        }
        let (binary, home) = self.paths()?;
        if !ready(&self.status().await?) {
            return Err("permission denied or accessibility service unavailable".into());
        }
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
        let mut snapshots = self.snapshots.lock().await;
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

    async fn translate_agent_target(&self, bot: &str, target: &str) -> Result<String, String> {
        let Some(rest) = target.strip_prefix('@') else {
            return Ok(target.to_owned());
        };
        let Some((scope, element)) = rest.split_once(':') else {
            return Ok(target.to_owned());
        };
        if !scope.starts_with("obs-") {
            return Ok(target.to_owned());
        }
        let snapshot_id = {
            let all = self.agent_observations.lock().await;
            all.get(bot)
                .and_then(|state| state.entries.get(scope))
                .map(|entry| entry.snapshot_id.clone())
                .ok_or(STALE)?
        };
        let Some(element) = element
            .strip_prefix('e')
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        else {
            return Err(STALE.into());
        };
        let legacy = format!("@{snapshot_id}:e{element}");
        let snapshots = self.snapshots.lock().await;
        if !snapshots
            .get(bot)
            .is_some_and(|snapshot| snapshot.targets.contains(&legacy))
        {
            return Err(STALE.into());
        }
        Ok(legacy)
    }

    async fn run_agent_command(
        &self,
        bot: &str,
        target: &str,
        action: AgentCommand<'_>,
    ) -> Result<Value, String> {
        let (binary, _) = self.paths()?;
        let amount_string;
        let (args, text, secret) = match action {
            AgentCommand::Click => (vec!["click", target], None, false),
            AgentCommand::Type(text) => (vec!["type", target, "--stdin"], Some(text), false),
            AgentCommand::TypeSecret(text) => (vec!["type", target, "--stdin"], Some(text), true),
            AgentCommand::SetValue(value) => {
                (vec!["set-value", target, "--stdin"], Some(value), false)
            }
            AgentCommand::Scroll { direction, amount } if (1..=10).contains(&amount) => {
                use crate::screen_driver::ScrollDirection::*;
                amount_string = amount.to_string();
                let direction = match direction {
                    Up => "up",
                    Down => "down",
                    Left => "left",
                    Right => "right",
                };
                (
                    vec![
                        "scroll",
                        target,
                        "--direction",
                        direction,
                        "--amount",
                        &amount_string,
                    ],
                    None,
                    false,
                )
            }
            AgentCommand::Scroll { .. } => return Err("unsupported Local scroll amount".into()),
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
        if secret {
            Ok("done".into())
        } else {
            Ok(output)
        }
    }

    async fn perform_app(&self, bot: &str, command: &ScreenCommand) -> Result<Value, String> {
        if !command.is_app() {
            return Err("unsupported: Local input requires a snapshot target".into());
        }
        // A trailing observation without app/window derives its window from
        // the previous generation, which the invalidation below clears.
        let derived_observe_window = if matches!(
            command,
            ScreenCommand::AppObserve {
                app: None,
                window: None,
                ..
            }
        ) {
            self.agent_observations
                .lock()
                .await
                .get(bot)
                .and_then(AgentObservations::latest_window)
        } else {
            None
        };
        // A fresh observation (even one that then fails) invalidates the
        // previous generation before any await or validation error.
        if matches!(
            command,
            ScreenCommand::AppSnapshot { .. } | ScreenCommand::AppObserve { .. }
        ) {
            self.snapshots.lock().await.remove(bot);
            if let Some(state) = self.agent_observations.lock().await.get_mut(bot) {
                state.entries.clear();
            }
        }
        if !ready(&self.status().await?) {
            return Err("permission denied or accessibility service unavailable".into());
        }
        match command {
            ScreenCommand::AppWindows { query } => {
                if let Some(query) = query {
                    let query = query.trim();
                    if query.is_empty() || query.chars().count() > 200 || query.contains('\0') {
                        return Err(
                            "INVALID_ARGUMENT: app_windows query must be 1 to 200 characters"
                                .into(),
                        );
                    }
                }
                let mut windows = self.windows().await?;
                let processes = processes();
                windows.retain(|w| targetable(w, &processes));
                let records: Vec<Value> = windows
                    .into_iter()
                    .map(|window| {
                        serde_json::json!({
                            "app": window.app_name,
                            "window_id": window.id,
                            "id": window.id,
                            "title": window.title,
                            "app_name": window.app_name,
                            "name": window.app_name,
                            "canonical_app_id": agent_canonical_app_id(&window.app_name),
                            "bundle_id": Value::Null,
                            "bundleId": Value::Null,
                            "pid": window.pid,
                            "process_instance": window.process_instance,
                            "accessible": window.accessible,
                            "is_on_screen": true,
                            "on_current_space": Value::Null,
                            "bounds": Value::Null,
                        })
                    })
                    .collect();
                let records = match query.as_deref().map(str::trim) {
                    Some(needle) => records
                        .into_iter()
                        .filter(|record| agent_record_matches(record, needle))
                        .collect(),
                    None => records,
                };
                Ok(Value::Array(records))
            }
            ScreenCommand::AppSnapshot { window } => self.take_snapshot(bot, window).await,
            ScreenCommand::AppObserve {
                app,
                window,
                query,
                show_diff,
                include_menus,
                screenshot,
                preview: _,
                max_elements,
                authorized_app_id,
            } => {
                if query.is_some()
                    || *show_diff
                    || *include_menus
                    || *screenshot
                    || max_elements.is_some()
                {
                    return Err("unsupported: the legacy agent-desktop driver cannot apply query, show_diff, include_menus, screenshot, or max_elements; install the DSH CUA helper for the full app_observe surface".into());
                }
                let (window, app_name) = match window {
                    Some(window) => (
                        window.clone(),
                        self.authorize_window(window, authorized_app_id.as_deref())
                            .await?,
                    ),
                    None => {
                        let Some(app) = app.as_deref() else {
                            // A batch's trailing observation may omit both when
                            // its steps used element refs: continue with the
                            // newest window this Bot observed.
                            let Some(window) = derived_observe_window.clone() else {
                                return Err(
                                    "INVALID_ARGUMENT: app_observe needs an app or window from app_windows"
                                        .into(),
                                );
                            };
                            let windows = self.all_windows().await?;
                            let Some(owner) = windows.iter().find(|owner| owner.id == window)
                            else {
                                return Err(
                                    "WINDOW_UNAVAILABLE: the latest observed window is closed; pass app or window from app_windows"
                                        .into(),
                                );
                            };
                            if let Some(refusal) = protected_credential_refusal(&owner.app_name) {
                                return Err(refusal);
                            }
                            verify_authorized_app(&owner.app_name, authorized_app_id.as_deref())?;
                            if !targetable(owner, &processes()) {
                                return Err(
                                    "WINDOW_UNAVAILABLE: the latest observed window is closed; pass app or window from app_windows"
                                        .into(),
                                );
                            }
                            let app_name = owner.app_name.clone();
                            let data = self.take_snapshot(bot, &window).await?;
                            let snapshot_id =
                                data["snapshot_id"].as_str().unwrap_or_default().to_owned();
                            let token = {
                                let mut all = self.agent_observations.lock().await;
                                let state = all.entry(bot.to_owned()).or_default();
                                state.next_obs += 1;
                                let token = format!("obs-{}", state.next_obs);
                                state.entries.insert(
                                    token.clone(),
                                    AgentObservation {
                                        snapshot_id,
                                        window_id: window.clone(),
                                        app_name,
                                    },
                                );
                                token
                            };
                            let mut text = format!(
                                "app: legacy  window: {window}  snapshot: {token}\nElement refs: @{token}:e<id> (the snapshot's own @<snap>:e<id> refs are also accepted)\n"
                            );
                            match data.get("tree") {
                                Some(Value::String(tree)) => text.push_str(tree),
                                Some(tree) => {
                                    if let Ok(rendered) = serde_json::to_string(tree) {
                                        text.push_str(&rendered);
                                    }
                                }
                                None => {}
                            }
                            text.push('\n');
                            truncate_observation(&mut text);
                            return Ok(Value::String(text));
                        };
                        if let Some(refusal) = protected_credential_refusal(app) {
                            return Err(refusal);
                        }
                        let windows = self.windows().await?;
                        let processes = processes();
                        let matching: Vec<Window> = windows
                            .into_iter()
                            .filter(|w| w.app_name.eq_ignore_ascii_case(app))
                            .collect();
                        if let Some(first) = matching.first() {
                            verify_authorized_app(&first.app_name, authorized_app_id.as_deref())?;
                        }
                        let matching: Vec<Window> = matching
                            .into_iter()
                            .filter(|w| targetable(w, &processes))
                            .collect();
                        match matching.len() {
                            0 => {
                                return Err(format!(
                                    "WINDOW_UNAVAILABLE: application {app:?} has no targetable window; call app_windows"
                                ));
                            }
                            1 => (matching[0].id.clone(), matching[0].app_name.clone()),
                            count => {
                                let names: Vec<String> = matching
                                    .iter()
                                    .take(5)
                                    .map(|window| format!("{:?}", window.id))
                                    .collect();
                                return Err(format!(
                                    "INVALID_ARGUMENT: application {app:?} has {count} windows; pass window from app_windows (for example {})",
                                    names.join(", ")
                                ));
                            }
                        }
                    }
                };
                let data = self.take_snapshot(bot, &window).await?;
                let snapshot_id = data["snapshot_id"].as_str().unwrap_or_default().to_owned();
                let token = {
                    let mut all = self.agent_observations.lock().await;
                    let state = all.entry(bot.to_owned()).or_default();
                    state.next_obs += 1;
                    let token = format!("obs-{}", state.next_obs);
                    state.entries.insert(
                        token.clone(),
                        AgentObservation {
                            snapshot_id,
                            window_id: window.clone(),
                            app_name,
                        },
                    );
                    token
                };
                let mut text = format!(
                    "app: {}  window: {window}  snapshot: {token}\nElement refs: @{token}:e<id> (the snapshot's own @<snap>:e<id> refs are also accepted)\n",
                    app.as_deref().unwrap_or("legacy")
                );
                match data.get("tree") {
                    Some(Value::String(tree)) => text.push_str(tree),
                    Some(tree) => {
                        if let Ok(rendered) = serde_json::to_string(tree) {
                            text.push_str(&rendered);
                        }
                    }
                    None => {}
                }
                text.push('\n');
                truncate_observation(&mut text);
                Ok(Value::String(text))
            }
            ScreenCommand::AppAct {
                app: _,
                window: _,
                action,
                authorized_app_id,
                allow_foreground,
                preview: _,
            } => {
                use neha::computer::{AppAction, AppMouseButton};
                let target = match action {
                    AppAction::Click {
                        target: Some(target),
                        ..
                    }
                    | AppAction::Hover {
                        target: Some(target),
                        ..
                    }
                    | AppAction::Scroll {
                        target: Some(target),
                        ..
                    }
                    | AppAction::Type {
                        target: Some(target),
                        ..
                    }
                    | AppAction::Paste {
                        target: Some(target),
                        ..
                    }
                    | AppAction::SetValue { target, .. }
                    | AppAction::SelectText { target, .. }
                    | AppAction::Invoke { target }
                    | AppAction::PerformAction { target, .. } => Some(target.as_str()),
                    _ => None,
                };
                if let Some(target) = target {
                    self.authorize_target(bot, target, authorized_app_id.as_deref())
                        .await?;
                }
                if matches!(action, AppAction::Activate)
                    && authorized_app_id.is_some()
                    && !allow_foreground
                {
                    return Err(format!(
                        "{}: bringing an application to the foreground needs the user's permission",
                        neha::computer::FOREGROUND_NOT_ALLOWED_CODE
                    ));
                }
                let result = match action {
                    AppAction::Wait { ms } => {
                        if !(1..=25_000).contains(ms) {
                            return Err(
                                "INVALID_ARGUMENT: wait must be 1 to 25000 milliseconds".into(),
                            );
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(*ms)).await;
                        Ok("done".into())
                    }
                    AppAction::Click {
                        target: Some(target),
                        x: None,
                        y: None,
                        relative: false,
                        button: AppMouseButton::Left,
                        count: 1,
                        modifiers,
                    } if modifiers.is_empty() => {
                        let target = self.translate_agent_target(bot, target).await?;
                        self.run_agent_command(bot, &target, AgentCommand::Click)
                            .await
                    }
                    AppAction::Scroll {
                        target: Some(target),
                        x: None,
                        y: None,
                        delta_x,
                        delta_y,
                        ..
                    } => {
                        if !(-10..=10).contains(delta_x) || !(-10..=10).contains(delta_y) {
                            return Err(
                                "INVALID_ARGUMENT: scroll deltas must be integers from -10 to 10"
                                    .into(),
                            );
                        }
                        if *delta_x == 0 && *delta_y == 0 {
                            return Err(
                                "INVALID_ARGUMENT: scroll needs a non-zero delta_x or delta_y"
                                    .into(),
                            );
                        }
                        if *delta_x != 0 && *delta_y != 0 {
                            return Err(
                                "unsupported: the legacy agent-desktop driver scrolls one axis at a time"
                                    .into(),
                            );
                        }
                        use crate::screen_driver::ScrollDirection::*;
                        let (direction, amount) = if *delta_y > 0 {
                            (Up, *delta_y)
                        } else if *delta_y < 0 {
                            (Down, -*delta_y)
                        } else if *delta_x > 0 {
                            (Left, *delta_x)
                        } else {
                            (Right, -*delta_x)
                        };
                        let Ok(amount) = u8::try_from(amount) else {
                            return Err("INVALID_ARGUMENT: invalid scroll amount".into());
                        };
                        let target = self.translate_agent_target(bot, target).await?;
                        self.run_agent_command(
                            bot,
                            &target,
                            AgentCommand::Scroll { direction, amount },
                        )
                        .await
                    }
                    AppAction::Scroll { .. } => {
                        return Err("unsupported: the legacy agent-desktop driver scrolls a target element from app_observe; pass target without x/y".into());
                    }
                    AppAction::Type {
                        target: Some(target),
                        text,
                    } => {
                        let target = self.translate_agent_target(bot, target).await?;
                        self.run_agent_command(bot, &target, AgentCommand::Type(text))
                            .await
                    }
                    AppAction::SetValue { target, value } => {
                        let target = self.translate_agent_target(bot, target).await?;
                        self.run_agent_command(bot, &target, AgentCommand::SetValue(value))
                            .await
                    }
                    _ => Err("unsupported: the legacy agent-desktop driver supports app_act wait, and click, scroll, type, and set_value with element targets from app_observe; install the DSH CUA helper for the full action set".into()),
                };
                result.map(|_| "done".into())
            }
            ScreenCommand::AppClick { target } => {
                let target = self.translate_agent_target(bot, target).await?;
                self.run_agent_command(bot, &target, AgentCommand::Click)
                    .await
            }
            ScreenCommand::AppType { target, text } => {
                let target = self.translate_agent_target(bot, target).await?;
                self.run_agent_command(bot, &target, AgentCommand::Type(text))
                    .await
            }
            ScreenCommand::AppTypeSecret {
                target,
                text,
                authorized_app_id,
            } => {
                self.authorize_target(bot, target, authorized_app_id.as_deref())
                    .await?;
                let target = self.translate_agent_target(bot, target).await?;
                self.run_agent_command(bot, &target, AgentCommand::TypeSecret(text))
                    .await
            }
            ScreenCommand::AppSetValue { target, value } => {
                let target = self.translate_agent_target(bot, target).await?;
                self.run_agent_command(bot, &target, AgentCommand::SetValue(value))
                    .await
            }
            ScreenCommand::AppScroll {
                target,
                direction,
                amount,
            } => {
                let target = self.translate_agent_target(bot, target).await?;
                self.run_agent_command(
                    bot,
                    &target,
                    AgentCommand::Scroll {
                        direction: *direction,
                        amount: *amount,
                    },
                )
                .await
            }
            _ => Err("unsupported Local action".into()),
        }
    }
}

fn agent_record_matches(record: &Value, query: &str) -> bool {
    let needle = query.to_ascii_lowercase();
    for key in [
        "app",
        "app_name",
        "name",
        "bundle_id",
        "bundleId",
        "pid",
        "window_id",
        "id",
        "title",
    ] {
        if let Some(value) = record.get(key)
            && match value {
                Value::String(text) => text.to_ascii_lowercase().contains(&needle),
                Value::Number(number) => number.to_string().contains(&needle),
                _ => false,
            }
        {
            return true;
        }
    }
    false
}

fn truncate_observation(text: &mut String) {
    const LIMIT: usize = 48 * 1024;
    if text.len() <= LIMIT {
        return;
    }
    let mut end = LIMIT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n[observation text truncated]\n");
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
pub(super) struct Processes {
    #[cfg(any(windows, not(any(target_os = "linux", target_os = "macos"))))]
    system: Option<System>,
    #[cfg(windows)]
    snapshot_start: u64,
}

pub(super) fn processes() -> Processes {
    #[cfg(windows)]
    let snapshot_start = process_tree::snapshot_start();
    #[cfg(any(windows, not(any(target_os = "linux", target_os = "macos"))))]
    let system = match System::new() {
        Ok(mut system) => {
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().without_tasks(),
            );
            Some(system)
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::computer::screen",
                error = %error,
                "could not initialize process table snapshot; refusing input targets"
            );
            None
        }
    };
    Processes {
        #[cfg(any(windows, not(any(target_os = "linux", target_os = "macos"))))]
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

pub(super) fn pid_is_targetable_in(pid: u32, processes: &Processes) -> bool {
    pid_is_targetable(pid, processes)
}

fn pid_is_targetable(pid: u32, processes: &Processes) -> bool {
    let _ = processes;
    let desktop = desktop_pid();
    #[cfg(windows)]
    return process_tree::targetable(pid, desktop, processes);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return unix_process::targetable(pid, desktop, unix_process::lookup);
    #[cfg(all(not(windows), not(any(target_os = "linux", target_os = "macos"))))]
    return unix_pid_is_targetable(pid, desktop, processes.system.as_ref());
}

fn desktop_pid() -> Option<u32> {
    std::env::var("NEHA_DESKTOP_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
}

fn protected_name(name: &str) -> bool {
    name.is_empty()
        || name == "neha"
        || name.starts_with("neha-")
        || name.starts_with("neha.")
        || name.starts_with("neha_")
        || name.starts_with("dsh-cua")
        || name.starts_with("dsh computer use")
}

/// The canonical application identity of one agent-desktop application name.
fn agent_canonical_app_id(app_name: &str) -> String {
    neha::computer::canonical_app_id_for(None, None, app_name)
}

/// Why one agent-desktop application is a protected credential app.
fn protected_credential_refusal(app_name: &str) -> Option<String> {
    neha::computer::protected_credential_app(None, None, app_name)
        .map(|reason| format!("PROTECTED_APP: {reason}"))
}

/// Verifies one agent-desktop target against the Space's authorized identity.
fn verify_authorized_app(app_name: &str, authorized_app_id: Option<&str>) -> Result<(), String> {
    let Some(expected) = authorized_app_id else {
        return Ok(());
    };
    let actual = agent_canonical_app_id(app_name);
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{}: this action targets application {actual:?}, but the user authorized {expected:?}",
            neha::computer::APP_NOT_AUTHORIZED_CODE
        ))
    }
}

#[cfg(all(not(windows), not(any(target_os = "linux", target_os = "macos"))))]
fn unix_pid_is_targetable(mut pid: u32, desktop: Option<u32>, system: Option<&System>) -> bool {
    let Some(system) = system else {
        return false;
    };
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

    /// Shows the DSH helper's permission guide or opens the operating
    /// system's permission settings for one reported permission kind.
    ///
    /// The Space sends the permission name it shows (`accessibility` or
    /// `screen_recording`); this maps it to the helper's native spelling.
    pub async fn request_permission(
        &self,
        permission: &str,
        open_settings: bool,
    ) -> Result<String, String> {
        let Some(dsh) = &self.dsh_cua else {
            return Err(
                "this Local Computer has no DSH CUA helper to show a permission guide; grant the permission in the operating system settings and reconnect"
                    .to_owned(),
            );
        };
        if dsh.platform() == super::dsh_cua::Platform::Windows {
            return Err(
                "Windows desktop access follows the active interactive session; unlock and sign in to this computer, then reconnect"
                    .to_owned(),
            );
        }
        let native = match permission {
            "accessibility" => "accessibility",
            "screen_recording" | "screenRecording" => "screenRecording",
            other => {
                return Err(format!(
                    "unsupported permission {other:?}; expected accessibility or screen_recording"
                ));
            }
        };
        if open_settings {
            dsh.open_permission_settings(native).await?;
            Ok(
                "Opened the permission settings. Grant the permission to DSH Computer Use, then reconnect this Local Computer."
                    .to_owned(),
            )
        } else {
            dsh.request_permission(native).await?;
            Ok(
                "Opened the permission guide. Follow it for DSH Computer Use, then reconnect this Local Computer."
                    .to_owned(),
            )
        }
    }

    /// Performs one Bot action against the active driver's snapshots.
    pub async fn perform(
        &self,
        bot: &str,
        command: &ScreenCommand,
    ) -> Result<ScreenOutput, String> {
        if command.is_app() && self.dsh_cua.is_some() {
            match self.dsh_for_action().await {
                Some(dsh) => return dsh.perform(bot, command).await,
                None if self.installation.is_some() => {}
                None => {
                    let error = self
                        .dsh_state
                        .lock()
                        .await
                        .clone()
                        .and_then(Result::err)
                        .unwrap_or_else(|| "the DSH CUA helper is unavailable".to_owned());
                    return Err(format!(
                        "unsupported: the DSH CUA helper is unavailable ({error}) and no agent-desktop driver is installed"
                    ));
                }
            }
        }
        let value = self.perform_app(bot, command).await?;
        Ok(match value {
            Value::String(text) => ScreenOutput::Text(text),
            other => ScreenOutput::Text(other.to_string()),
        })
    }

    /// Releases held inputs, closes resident helper connections, and clears
    /// this channel's application references.
    pub async fn shutdown(&self) {
        if let Some(dsh) = &self.dsh_cua
            && let Err(error) = dsh.shutdown().await
        {
            tracing::warn!(
                target: "neha::computer::dsh_cua",
                error = %error,
                "the DSH CUA helper did not confirm cleanup"
            );
        }
        self.snapshots.lock().await.clear();
        self.agent_observations.lock().await.clear();
    }

    /// Releases held keys and mouse buttons after a User takes control or a
    /// Run is cancelled.
    pub async fn release_held_inputs(&self) -> Result<(), String> {
        if let Some(dsh) = &self.dsh_cua {
            dsh.release_held_inputs().await?;
        }
        Ok(())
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

    /// The snapshot walk this module used before the direct parent-chain check.
    ///
    /// Kept only as the reference the direct Linux lookup must agree with.
    #[cfg(target_os = "linux")]
    fn snapshot_targetable(mut pid: u32, desktop: Option<u32>, system: &sysinfo::System) -> bool {
        let mut seen = std::collections::HashSet::new();
        while seen.insert(pid) {
            if pid == 0 || pid == std::process::id() || Some(pid) == desktop {
                return false;
            }
            let Some(process) = system.process(sysinfo::Pid::from_u32(pid)) else {
                return false;
            };
            let name = process.name().to_string_lossy().to_ascii_lowercase();
            if super::protected_name(&name) {
                return false;
            }
            match process.parent().map(sysinfo::Pid::as_u32) {
                _ if pid == 1 => return true,
                Some(parent) if parent != 0 => pid = parent,
                _ => return false,
            }
        }
        false
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_proc_ancestry_agrees_with_the_process_table() {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("a child process");
        let mut system = System::new().expect("a process table snapshot");
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        let desktop = super::desktop_pid();
        let processes = super::processes();
        for pid in [0, 1, std::process::id(), child.id()] {
            let direct = verify_input_pid(pid).is_ok();
            assert_eq!(
                direct,
                snapshot_targetable(pid, desktop, &system),
                "the /proc parent-chain check agrees with the process-table snapshot for pid {pid}"
            );
            assert_eq!(direct, super::pid_is_targetable_in(pid, &processes));
        }
        child.kill().expect("the child is killed");
        child.wait().expect("the child is reaped");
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
