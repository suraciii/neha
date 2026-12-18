//! Resident client for the DSH Computer Use native helper.
//!
//! One Bot keeps one JSONL helper connection so its accessibility snapshots,
//! application handles, and held inputs belong to that Bot alone. The helper
//! runs as a shared per-user service: on macOS through the signed
//! `DSH Computer Use.app` launcher and Unix socket, on Windows through the
//! `--serve` connector and a per-user named pipe.

use std::collections::HashMap;
#[cfg(windows)]
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
#[cfg(windows)]
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::Mutex;

use super::connection::{JsonConnection, SharedConnection};
use super::coordinates::Coordinates;
use super::install::{Install, Verified};
use super::protocol::{ClientConfig, NativeError, Platform, handshake_refusal};
#[cfg(windows)]
use super::protocol::{MAX_HANDSHAKE_BYTES, parse_launcher_ready};

/// The stream type one resident helper connection uses on this platform.
#[cfg(unix)]
pub(crate) type HelperStream = tokio::net::UnixStream;
/// The Windows named pipe client stream.
#[cfg(windows)]
pub(crate) type HelperStream = tokio::net::windows::named_pipe::NamedPipeClient;

/// The helper process is owned by this daemon channel.
pub(crate) struct DshCua {
    install: Install,
    config: ClientConfig,
    #[cfg(unix)]
    runtime_directory: PathBuf,
    bots: Mutex<HashMap<String, std::sync::Arc<Mutex<BotEntry>>>>,
    system: Mutex<Option<SharedConnection<HelperStream>>>,
    #[cfg(windows)]
    windows_helper: Mutex<Option<WindowsHelper>>,
    cleanup_unconfirmed: AtomicBool,
    /// Test-only handshaken connections consumed before launching a helper.
    #[cfg(test)]
    test_connections: Mutex<Vec<SharedConnection<HelperStream>>>,
}

/// One Bot's helper connection and application-reference state.
pub(crate) struct BotEntry {
    connection: Option<SharedConnection<HelperStream>>,
    state: BotAppState,
}

/// One Bot's application references, observations, and coordinate cache.
#[derive(Default)]
pub(crate) struct BotAppState {
    pub(super) app_refs: HashMap<String, String>,
    pub(super) app_names: HashMap<String, String>,
    pub(super) selector_refs: HashMap<String, String>,
    pub(super) windows: HashMap<String, String>,
    pub(super) observations: HashMap<String, Observation>,
    pub(super) latest_observation: HashMap<(String, Option<String>), String>,
    pub(super) latest_app: Option<String>,
    pub(super) next_app: u64,
    pub(super) next_obs: u64,
    pub(super) coordinates: Coordinates,
    /// Window activity rows drained from the helper that no successful
    /// observation has covered yet. Rows for one window are preserved while
    /// another window is observed or acted on, so an unrelated window can
    /// never hide real activity in the target window.
    ///
    /// The queue is bounded only by the helper's activity session lifetime
    /// (and this Bot's channel); rows for windows the Bot never observes or
    /// acts on accumulate until then rather than being dropped unsafely.
    pub(super) activity: Vec<Value>,
    /// The app reference and window of the most recent targeted action.
    ///
    /// A batch's trailing observation that names neither app nor window uses
    /// this scope so it observes the application its `target` references
    /// belong to; a successful observation clears it.
    pub(super) last_scope: Option<(String, Option<String>)>,
}

pub(super) struct Observation {
    pub(super) app_ref: String,
    pub(super) app_handle: String,
    pub(super) window_id: Option<String>,
    pub(super) snapshot_id: String,
    pub(super) elements: HashMap<String, ElementInfo>,
    /// Whether the helper returned a structured `elements` list. A pinned
    /// helper always does; an older response omits it and leaves target
    /// validation to the helper.
    pub(super) complete_elements: bool,
}

pub(super) struct ElementInfo {
    pub(super) value_writable: Option<bool>,
}

pub(super) struct WindowInfo {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) bounds: Bounds,
    pub(super) on_screen: bool,
    pub(super) on_current_space: Option<bool>,
    pub(super) cache_only: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

impl WindowInfo {
    pub(super) fn json(&self, app_ref: &str, app_name: &str) -> Value {
        json!({
            "app": app_ref,
            "window_id": self.id,
            "id": self.id,
            "title": self.title,
            "app_name": app_name,
            "name": app_name,
            "pid": Value::Null,
            "is_on_screen": self.on_screen,
            "on_current_space": self.on_current_space,
            "bounds": {
                "x": self.bounds.x,
                "y": self.bounds.y,
                "width": self.bounds.width,
                "height": self.bounds.height,
            },
        })
    }
}

impl DshCua {
    /// Opens a resident client for one verified-or-candidate installation.
    pub(crate) fn new(install: Install, config: ClientConfig) -> Self {
        Self {
            install,
            config,
            #[cfg(unix)]
            runtime_directory: default_runtime_directory(),
            bots: Mutex::new(HashMap::new()),
            system: Mutex::new(None),
            #[cfg(windows)]
            windows_helper: Mutex::new(None),
            cleanup_unconfirmed: AtomicBool::new(false),
            #[cfg(test)]
            test_connections: Mutex::new(Vec::new()),
        }
    }

    /// Queues a handshaken connection for tests instead of launching a helper.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) async fn inject_test_connection(&self, connection: SharedConnection<HelperStream>) {
        self.test_connections.lock().await.push(connection);
    }

    /// Reads the helper's permission observations.
    pub(crate) async fn probe(
        &self,
    ) -> Result<(bool, Vec<crate::channel::PlatformPermission>), String> {
        let capabilities = self
            .system_request("getCapabilities", json!({}))
            .await
            .map_err(|error| error.to_message())?;
        let accessibility = capabilities
            .pointer("/permissions/accessibility")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let screen_recording = capabilities
            .pointer("/permissions/screenRecording")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut permissions = vec![crate::channel::PlatformPermission {
            kind: "accessibility".to_owned(),
            state: if accessibility { "granted" } else { "denied" }.to_owned(),
        }];
        if self.config.platform == Platform::MacOs {
            permissions.push(crate::channel::PlatformPermission {
                kind: "screen_recording".to_owned(),
                state: if screen_recording {
                    "granted"
                } else {
                    "denied"
                }
                .to_owned(),
            });
        }
        Ok((accessibility, permissions))
    }

    /// The platform semantics this client was built with.
    pub(crate) fn platform(&self) -> Platform {
        self.config.platform
    }

    /// Requests the helper's built-in permission guide for one native
    /// permission (`accessibility` or `screenRecording`). macOS opens the
    /// guide window and the matching System Settings pane; the pinned Windows
    /// helper answers UNSUPPORTED instead, which the daemon turns into a
    /// readable session-status message.
    pub(crate) async fn request_permission(&self, permission: &str) -> Result<String, String> {
        let guide = if self.config.platform == Platform::MacOs {
            json!({
                "permission": permission,
                "settingsMessage": "Enable the permission for DSH Computer Use",
                "instruction": "Turn on the permission for DSH Computer Use in System Settings",
                "backLabel": "Back",
                "finderLabel": "Finder",
                "unavailableMessage": "The permission settings are unavailable",
                "pollIntervalMs": 1000,
            })
        } else {
            json!({"permission": permission})
        };
        self.system_request("requestPermission", guide)
            .await
            .map(|value| value.to_string())
            .map_err(|error| error.to_message())
    }

    /// Opens the platform's permission settings for one native permission.
    pub(crate) async fn open_permission_settings(
        &self,
        permission: &str,
    ) -> Result<String, String> {
        let params = if self.config.platform == Platform::MacOs {
            json!({
                "permission": permission,
                "settingsMessage": "Open System Settings > Privacy & Security and grant DSH Computer Use this permission",
            })
        } else {
            json!({"permission": permission})
        };
        self.system_request("openPermissionSettings", params)
            .await
            .map(|value| value.to_string())
            .map_err(|error| error.to_message())
    }

    /// Runs one screen/application command for a Bot.
    pub(crate) async fn perform(
        &self,
        bot: &str,
        command: &crate::screen_driver::ScreenCommand,
    ) -> Result<crate::screen_backend::ScreenOutput, String> {
        use crate::screen_driver::ScreenCommand;
        let entry = self.bot_entry(bot).await;
        let mut guard = entry.lock().await;
        match command {
            ScreenCommand::AppWindows { query } => {
                self.perform_windows(&mut guard, query.as_deref()).await
            }
            ScreenCommand::AppObserve {
                app,
                window,
                query,
                show_diff,
                include_menus,
                screenshot,
                max_elements,
            } => {
                let connection = guard.connection.clone().ok_or_else(stale_app_error)?;
                let observation = super::observe::observe(
                    &connection,
                    &mut guard.state,
                    &self.config,
                    super::observe::ObserveRequest {
                        app: app.as_deref(),
                        window: window.as_deref(),
                        query: query.as_deref(),
                        show_diff: *show_diff,
                        include_menus: *include_menus,
                        screenshot: *screenshot,
                        max_elements: *max_elements,
                    },
                )
                .await;
                match observation {
                    Ok((text, picture)) => {
                        Ok(crate::screen_backend::ScreenOutput::Observation { text, picture })
                    }
                    Err(error) => {
                        if error.fatal {
                            guard.connection = None;
                            guard.state = BotAppState::default();
                        }
                        Err(error.to_message())
                    }
                }
            }
            ScreenCommand::AppAct { app, window, action } => {
                if self.cleanup_unconfirmed.load(Ordering::SeqCst) {
                    return Err("INPUT_CLEANUP_UNCONFIRMED: native cleanup was not confirmed; inspect the desktop for stuck keys or buttons and reconnect before further input".to_owned());
                }
                let connection = guard.connection.clone().ok_or_else(stale_app_error)?;
                match super::observe::perform_action(
                    &connection,
                    &mut guard.state,
                    &self.config,
                    app.as_deref(),
                    window.as_deref(),
                    action,
                )
                .await
                {
                    Ok(text) => Ok(crate::screen_backend::ScreenOutput::Text(text)),
                    Err(error) => {
                        if error.fatal {
                            // A broken transport aborts the action after it
                            // may have pressed keys or mouse buttons; the
                            // helper can no longer confirm their release.
                            self.cleanup_unconfirmed.store(true, Ordering::SeqCst);
                            guard.connection = None;
                            guard.state = BotAppState::default();
                        } else {
                            self.release_after_error(&connection, &mut guard).await;
                        }
                        Err(error.to_message())
                    }
                }
            }
            ScreenCommand::AppTypeSecret { target, text } => {
                if self.cleanup_unconfirmed.load(Ordering::SeqCst) {
                    return Err("INPUT_CLEANUP_UNCONFIRMED: native cleanup was not confirmed; inspect the desktop for stuck keys or buttons and reconnect before further input".to_owned());
                }
                let connection = guard.connection.clone().ok_or_else(stale_app_error)?;
                let result = super::observe::type_secret(
                    &connection,
                    &mut guard.state,
                    &self.config,
                    target,
                    text,
                )
                .await;
                match &result {
                    Err(error) if error.fatal => {
                        self.cleanup_unconfirmed.store(true, Ordering::SeqCst);
                        guard.connection = None;
                        guard.state = BotAppState::default();
                    }
                    Err(_) => {
                        self.release_after_error(&connection, &mut guard).await;
                    }
                    Ok(()) => {}
                }
                result.map(|()| crate::screen_backend::ScreenOutput::Text("done".to_owned()))
                    .map_err(|error| error.to_message())
            }
            ScreenCommand::AppSnapshot { .. }
            | ScreenCommand::AppClick { .. }
            | ScreenCommand::AppType { .. }
            | ScreenCommand::AppSetValue { .. }
            | ScreenCommand::AppScroll { .. } => Err(
                "unsupported: this Computer's DSH CUA driver uses app_observe and app_act; reconnect with an updated Space"
                    .to_owned(),
            ),
            _ => Err("unsupported: this is not a Local application action".to_owned()),
        }
    }

    /// Releases held native inputs after a refused or failed action on a
    /// still-open connection. An unconfirmed release trips the input breaker.
    async fn release_after_error(
        &self,
        connection: &SharedConnection<HelperStream>,
        guard: &mut BotEntry,
    ) {
        if let Err(error) = connection
            .request("releaseHeldInputs", json!({}), self.config.timeout_ms)
            .await
        {
            self.cleanup_unconfirmed.store(true, Ordering::SeqCst);
            if error.fatal {
                guard.connection = None;
                guard.state = BotAppState::default();
            }
        }
    }

    async fn perform_windows(
        &self,
        entry: &mut BotEntry,
        query: Option<&str>,
    ) -> Result<crate::screen_backend::ScreenOutput, String> {
        if let Some(query) = query {
            let query = query.trim();
            if query.is_empty() || query.chars().count() > 200 || query.contains('\0') {
                return Err(
                    "INVALID_ARGUMENT: app_windows query must be 1 to 200 characters".to_owned(),
                );
            }
        }
        if entry.connection.is_none() {
            match self.open_connection().await {
                Ok(connection) => entry.connection = Some(connection),
                Err(error) => return Err(error.to_message()),
            }
        }
        let connection = entry
            .connection
            .clone()
            .ok_or_else(|| "unsupported: the DSH CUA helper is unavailable".to_owned())?;
        match super::observe::list_windows(
            &connection,
            &mut entry.state,
            &self.config,
            query.map(str::trim),
        )
        .await
        {
            Ok(records) => {
                let text = serde_json::to_string(&records).unwrap_or_else(|_| "[]".to_owned());
                Ok(crate::screen_backend::ScreenOutput::Text(text))
            }
            Err(error) => {
                if error.fatal {
                    entry.connection = None;
                    entry.state = BotAppState::default();
                }
                Err(error.to_message())
            }
        }
    }

    async fn bot_entry(&self, bot: &str) -> std::sync::Arc<Mutex<BotEntry>> {
        let mut bots = self.bots.lock().await;
        if let Some(entry) = bots.get(bot) {
            return std::sync::Arc::clone(entry);
        }
        let entry = std::sync::Arc::new(Mutex::new(BotEntry {
            connection: None,
            state: BotAppState::default(),
        }));
        bots.insert(bot.to_owned(), std::sync::Arc::clone(&entry));
        entry
    }

    async fn system_request(&self, method: &str, params: Value) -> Result<Value, NativeError> {
        let timeout = self.config.request_timeout_ms(method);
        let mut last_error = None;
        for attempt in 0..2 {
            let connection = {
                let mut system = self.system.lock().await;
                if system.is_none() {
                    *system = Some(self.open_connection().await?);
                }
                system.as_ref().expect("system connection").clone()
            };
            match connection.request(method, params.clone(), timeout).await {
                Ok(value) => return Ok(value),
                Err(error) if error.fatal => {
                    let mut system = self.system.lock().await;
                    if system
                        .as_ref()
                        .is_some_and(|current| current.same(&connection))
                    {
                        *system = None;
                    }
                    last_error = Some(error);
                    if attempt == 0 {
                        continue;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            NativeError::fatal(
                "NATIVE_CLOSED",
                "the native helper connection is unavailable",
            )
        }))
    }

    /// Releases every held key and mouse button on every Bot connection.
    ///
    /// Called when a User takes control, a Run is cancelled, or the channel is
    /// shutting down. A failure marks native input unusable until reconnect.
    pub(crate) async fn release_held_inputs(&self) -> Result<(), String> {
        let entries: Vec<std::sync::Arc<Mutex<BotEntry>>> = {
            let bots = self.bots.lock().await;
            bots.values().cloned().collect()
        };
        let mut failures = Vec::new();
        for entry in entries {
            let mut guard = entry.lock().await;
            let Some(connection) = guard.connection.clone() else {
                continue;
            };
            let result = connection
                .request("releaseHeldInputs", json!({}), self.config.timeout_ms)
                .await;
            if let Err(error) = result {
                if error.fatal {
                    guard.connection = None;
                    guard.state = BotAppState::default();
                }
                self.cleanup_unconfirmed.store(true, Ordering::SeqCst);
                failures.push(error.to_message());
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "INPUT_CLEANUP_UNCONFIRMED: releasing native held inputs failed ({}); inspect the desktop for stuck keys or buttons",
                failures.join("; ")
            ))
        }
    }

    /// Closes every helper connection and the resident helper connector.
    pub(crate) async fn shutdown(&self) -> Result<(), String> {
        let mut failures = Vec::new();
        let entries: Vec<std::sync::Arc<Mutex<BotEntry>>> = {
            let bots = self.bots.lock().await;
            bots.values().cloned().collect()
        };
        for entry in entries {
            let mut guard = entry.lock().await;
            if let Some(connection) = guard.connection.take() {
                // Release held inputs before closing; the helper also
                // releases them on connection disposal, but an explicit ack
                // makes an unconfirmed cleanup visible here.
                if let Err(error) = connection
                    .request("releaseHeldInputs", json!({}), self.config.timeout_ms)
                    .await
                    && !error.fatal
                {
                    failures.push(error.to_message());
                }
                if let Err(error) = connection.close(self.config.grace_ms).await {
                    failures.push(error.to_message());
                }
            }
            guard.state = BotAppState::default();
        }
        if let Some(connection) = self.system.lock().await.take()
            && let Err(error) = connection.close(self.config.grace_ms).await
        {
            failures.push(error.to_message());
        }
        #[cfg(windows)]
        if let Some(mut helper) = self.windows_helper.lock().await.take()
            && let Err(error) = helper.shutdown(self.config.grace_ms).await
        {
            failures.push(error);
        }
        if failures.is_empty() {
            Ok(())
        } else {
            self.cleanup_unconfirmed.store(true, Ordering::SeqCst);
            Err(format!(
                "INPUT_CLEANUP_UNCONFIRMED: native cleanup was not confirmed ({}); inspect the desktop for stuck keys or buttons",
                failures.join("; ")
            ))
        }
    }

    async fn open_connection(&self) -> Result<SharedConnection<HelperStream>, NativeError> {
        #[cfg(test)]
        {
            let mut queue = self.test_connections.lock().await;
            if !queue.is_empty() {
                return Ok(queue.remove(0));
            }
        }
        let verified = self
            .install
            .verified()
            .await
            .map_err(|message| NativeError::fatal("NATIVE_STARTUP", message))?;
        #[cfg(unix)]
        {
            self.open_unix(&verified).await
        }
        #[cfg(windows)]
        {
            self.open_windows(&verified).await
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = verified;
            Err(NativeError::fatal(
                "NATIVE_STARTUP",
                "the DSH CUA helper has no transport on this platform",
            ))
        }
    }

    #[cfg(unix)]
    async fn open_unix(
        &self,
        verified: &Verified,
    ) -> Result<SharedConnection<HelperStream>, NativeError> {
        let directory = &self.runtime_directory;
        super::install::ensure_runtime_directory(directory)
            .map_err(|message| NativeError::fatal("NATIVE_RUNTIME_DIRECTORY", message))?;
        let socket_path = directory.join(format!("{}.sock", verified.runtime_key));
        let deadline = Instant::now() + Duration::from_millis(self.config.connect_timeout_ms);
        loop {
            self.launch_shared(verified).await?;
            if Instant::now() >= deadline {
                return Err(NativeError::fatal(
                    "NATIVE_CONNECT_TIMEOUT",
                    format!(
                        "the DSH CUA helper did not become ready within {}ms",
                        self.config.connect_timeout_ms
                    ),
                ));
            }
            match tokio::net::UnixStream::connect(&socket_path).await {
                Ok(stream) => match JsonConnection::handshake(
                    stream,
                    &verified.runtime_key,
                    &self.config,
                    None,
                )
                .await
                {
                    Ok((connection, _ready)) => {
                        return Ok(SharedConnection::new(connection));
                    }
                    Err(error)
                        if matches!(
                            error.code.as_str(),
                            "NATIVE_EOF" | "NATIVE_IO" | "NATIVE_CONNECT"
                        ) =>
                    {
                        // The shared service may exit with its last client
                        // before admitting this connection; retry.
                    }
                    Err(error) => return Err(error),
                },
                Err(_) => {
                    // The socket may not exist yet while LaunchServices starts
                    // the service.
                }
            }
            if Instant::now() >= deadline {
                return Err(NativeError::fatal(
                    "NATIVE_CONNECT_TIMEOUT",
                    format!(
                        "the DSH CUA helper did not accept a connection within {}ms",
                        self.config.connect_timeout_ms
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[cfg(unix)]
    async fn launch_shared(&self, verified: &Verified) -> Result<(), NativeError> {
        let helper = self.install.helper_path();
        let directory = self.runtime_directory.to_string_lossy().into_owned();
        let timeout_ms = self.config.connect_timeout_ms;
        let timeout = Duration::from_millis(timeout_ms.saturating_add(1000));
        let output = tokio::time::timeout(
            timeout,
            tokio::process::Command::new(&helper)
                .arg("--ensure-shared")
                .arg("--runtime-key")
                .arg(&verified.runtime_key)
                .arg("--runtime-directory")
                .arg(&directory)
                .arg("--startup-timeout-ms")
                .arg(timeout_ms.to_string())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let output = match output {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                return Err(NativeError::fatal(
                    "NATIVE_STARTUP",
                    format!("cannot start the DSH CUA helper: {error}"),
                ));
            }
            Err(_) => {
                return Err(NativeError::fatal(
                    "NATIVE_STARTUP_TIMEOUT",
                    "the DSH CUA helper launcher did not finish before its deadline",
                ));
            }
        };
        if output.status.success() {
            return Ok(());
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&output.stdout)
            && let Some(refusal) = handshake_refusal(&value)
        {
            return Err(NativeError::fatal(refusal.code, refusal.message));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr: String = stderr.trim().chars().take(512).collect();
        Err(NativeError::fatal(
            "NATIVE_STARTUP",
            format!(
                "the DSH CUA launcher failed ({}){}",
                output
                    .status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| format!("exit {code}")),
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                }
            ),
        ))
    }

    #[cfg(windows)]
    async fn open_windows(
        &self,
        verified: &Verified,
    ) -> Result<SharedConnection<HelperStream>, NativeError> {
        let mut ready = self.ensure_windows_helper(verified).await?;
        let timeout_ms = self.config.connect_timeout_ms.min(15_000);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            // A connector that exited after printing readiness can never
            // accept the pipe handshake; restart it instead of spinning on a
            // dead pipe name until the deadline.
            if !self.windows_helper_alive().await {
                ready = self.ensure_windows_helper(verified).await?;
            }
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&ready.endpoint) {
                Ok(pipe) => match JsonConnection::handshake(
                    pipe,
                    &ready.runtime_key,
                    &self.config,
                    Some(&ready.instance_id),
                )
                .await
                {
                    Ok((connection, _)) => return Ok(SharedConnection::new(connection)),
                    Err(error)
                        if matches!(
                            error.code.as_str(),
                            "NATIVE_EOF" | "NATIVE_IO" | "NATIVE_CONNECT"
                        ) =>
                    {
                        // The service may be between connections; retry.
                    }
                    Err(error) => return Err(error),
                },
                Err(_) => {}
            }
            if Instant::now() >= deadline {
                return Err(NativeError::fatal(
                    "NATIVE_CONNECT_TIMEOUT",
                    format!(
                        "the Windows DSH CUA helper did not accept a connection within {}ms; check helper diagnostics",
                        timeout_ms
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[cfg(windows)]
    async fn windows_helper_alive(&self) -> bool {
        let mut slot = self.windows_helper.lock().await;
        let Some(helper) = slot.as_mut() else {
            return false;
        };
        if helper.child.try_wait().ok().flatten().is_none() {
            return true;
        }
        *slot = None;
        false
    }

    #[cfg(windows)]
    async fn ensure_windows_helper(
        &self,
        verified: &Verified,
    ) -> Result<WindowsReady, NativeError> {
        let mut slot = self.windows_helper.lock().await;
        if let Some(helper) = slot.as_mut() {
            if helper.child.try_wait().ok().flatten().is_none() {
                return Ok(WindowsReady {
                    endpoint: helper.endpoint.clone(),
                    runtime_key: helper.runtime_key.clone(),
                    instance_id: helper.instance_id.clone(),
                });
            }
            *slot = None;
        }
        let helper =
            WindowsHelper::spawn(&self.install.helper_path(), verified, &self.config).await?;
        let ready = WindowsReady {
            endpoint: helper.endpoint.clone(),
            runtime_key: helper.runtime_key.clone(),
            instance_id: helper.instance_id.clone(),
        };
        *slot = Some(helper);
        Ok(ready)
    }
}

#[cfg(unix)]
fn default_runtime_directory() -> PathBuf {
    let uid = super::install::current_uid().unwrap_or(0);
    PathBuf::from(format!("/tmp/neha-dsh-cua-{uid}"))
}

fn stale_app_error() -> String {
    "STALE_APP: no native application handles are open; call app_windows to select applications again"
        .to_owned()
}

/// Whether a JSON window record matches one fuzzy query string.
pub(super) fn record_matches_query(record: &Value, query: &str) -> bool {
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

/// A helper application is protected when its name, bundle id, or path names
/// Neha, its installation, or the DSH helper itself.
///
/// Bundle IDs are matched exactly: the Neha desktop app is
/// `ai.neha.desktop`; `com.neha.app` stays protected as a historical spelling.
/// Names that merely look like Electron (a third-party app whose framework
/// path mentions Electron, or a base name that starts with "Electron") are
/// not Neha and stay targetable.
pub(super) fn protected_app_identity(
    name: &str,
    bundle_id: Option<&str>,
    identity: Option<&str>,
    selector: Option<&str>,
) -> bool {
    fn protected(text: &str) -> bool {
        let lower = text.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return false;
        }
        let base = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
        let base = base.strip_suffix(".exe").unwrap_or(base);
        let starts_with_neha = |text: &str| {
            text == "neha"
                || text.starts_with("neha-")
                || text.starts_with("neha.")
                || text.starts_with("neha_")
        };
        starts_with_neha(base)
            || base.starts_with("dsh-cua")
            || base.starts_with("dsh computer use")
            || starts_with_neha(&lower)
            || lower.contains("/neha.app/")
            || lower.contains("\\neha.app\\")
            || lower == "com.neha.app"
            || lower == "ai.neha.desktop"
            || lower.contains("/ai.neha.desktop/")
    }
    protected(name)
        || bundle_id.is_some_and(protected)
        || identity.is_some_and(protected)
        || selector.is_some_and(protected)
}

#[cfg(windows)]
struct WindowsReady {
    endpoint: String,
    runtime_key: String,
    instance_id: String,
}

#[cfg(windows)]
struct WindowsHelper {
    endpoint: String,
    runtime_key: String,
    instance_id: String,
    stdin: Option<tokio::process::ChildStdin>,
    child: tokio::process::Child,
}

#[cfg(windows)]
impl WindowsHelper {
    async fn spawn(
        helper: &Path,
        verified: &Verified,
        config: &ClientConfig,
    ) -> Result<Self, NativeError> {
        let instance_id = fresh_instance_id();
        let mut command = tokio::process::Command::new(helper);
        command
            .arg("--serve")
            .arg("--instance-id")
            .arg(&instance_id)
            .arg("--runtime-key")
            .arg(&verified.runtime_key)
            .arg("--connect-timeout-ms")
            .arg(config.connect_timeout_ms.to_string())
            .arg("--grace-ms")
            .arg(config.grace_ms.to_string())
            .arg("--host-pid")
            .arg(std::process::id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            NativeError::fatal(
                "NATIVE_STARTUP",
                format!("cannot start dsh-cua-windows.exe: {error}"),
            )
        })?;
        let mut stdout = child.stdout.take().ok_or_else(|| {
            NativeError::fatal("NATIVE_STARTUP", "the Windows helper stdout is unavailable")
        })?;
        let stderr = child.stderr.take();
        let stdin = child.stdin.take();
        let stderr_text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(mut stderr) = stderr {
            let sink = std::sync::Arc::clone(&stderr_text);
            tokio::spawn(async move {
                let mut buffer = [0_u8; 4096];
                loop {
                    let read = match stderr.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    if let Ok(mut text) = sink.lock() {
                        let remaining = 65_536usize.saturating_sub(text.len());
                        if remaining > 0 {
                            text.push_str(&String::from_utf8_lossy(&buffer[..read.min(remaining)]));
                        }
                    }
                }
            });
        }
        let deadline = Duration::from_millis(config.connect_timeout_ms);
        let line = match tokio::time::timeout(
            deadline,
            read_first_line(&mut stdout, MAX_HANDSHAKE_BYTES),
        )
        .await
        {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => {
                let diagnostic = stderr_text
                    .lock()
                    .map(|text| text.trim().chars().take(1024).collect::<String>())
                    .unwrap_or_default();
                let status = child.try_wait().ok().flatten();
                return Err(NativeError::fatal(
                    "NATIVE_EXITED",
                    format!(
                        "the Windows helper exited before readiness ({}){}; check Windows application-control policy and helper signing",
                        status
                            .map(|status| status.to_string())
                            .unwrap_or_else(|| "no status".to_owned()),
                        if diagnostic.is_empty() {
                            String::new()
                        } else {
                            format!(": {diagnostic}")
                        }
                    ),
                ));
            }
            Ok(Err(_)) => {
                return Err(NativeError::fatal(
                    "NATIVE_PROTOCOL",
                    "the Windows helper readiness frame exceeded its byte limit",
                ));
            }
            Err(_) => {
                let _ = child.kill().await;
                return Err(NativeError::fatal(
                    "NATIVE_CONNECT_TIMEOUT",
                    "the Windows helper did not report readiness before connect-timeout-ms",
                ));
            }
        };
        let value: Value = serde_json::from_slice(&line).map_err(|_| {
            NativeError::fatal(
                "NATIVE_PROTOCOL",
                "the Windows helper returned an invalid readiness frame",
            )
        })?;
        if let Some(refusal) = handshake_refusal(&value) {
            let _ = child.kill().await;
            return Err(NativeError::fatal(refusal.code, refusal.message));
        }
        let ready = parse_launcher_ready(&value, &verified.runtime_key, &instance_id)?;
        let endpoint = ready.endpoint.ok_or_else(|| {
            NativeError::fatal(
                "NATIVE_PROTOCOL",
                "the Windows helper readiness frame carries no endpoint",
            )
        })?;
        // The stdout frame names the shared service's own random instanceId;
        // the caller's `instance_id` is only the launcherId echoed back.
        let service_instance_id = ready.instance_id;
        // Drain any later stdout; the protocol treats unsolicited output as a
        // fault, so keep the child from blocking on a full pipe and record it.
        tokio::spawn(async move {
            let mut buffer = [0_u8; 4096];
            loop {
                match stdout.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        tracing::warn!(
                            target: "neha::computer::dsh_cua",
                            "the Windows helper wrote unsolicited output after readiness"
                        );
                    }
                }
            }
        });
        Ok(Self {
            endpoint,
            runtime_key: verified.runtime_key.clone(),
            instance_id: service_instance_id,
            stdin,
            child,
        })
    }

    async fn shutdown(&mut self, grace_ms: u64) -> Result<(), String> {
        let _ = self.stdin.take();
        let wait = tokio::time::timeout(Duration::from_millis(grace_ms), self.child.wait()).await;
        match wait {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => {
                let _ = self.child.kill().await;
                Err(format!(
                    "the Windows helper connector did not exit cleanly: {error}"
                ))
            }
            Err(_) => {
                let _ = self.child.kill().await;
                Err("the Windows helper connector did not exit within grace-ms".to_owned())
            }
        }
    }
}

#[cfg(windows)]
fn fresh_instance_id() -> String {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let low = (nanos as u64) ^ u64::from(std::process::id());
    let high = COUNTER.fetch_add(1, Ordering::Relaxed) ^ (nanos >> 64) as u64;
    format!("{low:016x}{high:016x}")
}

/// Reads one newline-terminated line one byte at a time without over-reading.
#[cfg(windows)]
async fn read_first_line<R: AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> Result<Option<Vec<u8>>, ()> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match reader.read(&mut byte).await {
            Ok(0) if line.is_empty() => return Ok(None),
            Ok(0) => return Ok(Some(line)),
            Ok(_) => {
                if byte[0] == b'\n' {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(Some(line));
                }
                line.push(byte[0]);
                if line.len() > limit {
                    return Err(());
                }
            }
            Err(_) if line.is_empty() => return Ok(None),
            Err(_) => return Ok(Some(line)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_query_matches_names_ids_titles_and_pids() {
        let record = json!({
            "app": "app-1",
            "window_id": "123",
            "title": "Quarterly Report – Notes",
            "app_name": "Notes",
            "bundle_id": "com.apple.Notes",
            "pid": 4321,
        });
        for query in ["notes", "APP-1", "quarterly", "123", "4321", "apple"] {
            assert!(record_matches_query(&record, query), "{query}");
        }
        assert!(!record_matches_query(&record, "safari"));
    }

    #[test]
    fn the_own_application_and_its_helpers_are_protected() {
        for (name, bundle) in [
            ("Neha", Some("ai.neha.desktop")),
            ("Something", Some("ai.neha.desktop")),
            ("Something", Some("com.neha.app")),
            ("neha-dev", None),
            ("Neha", None),
            ("DSH Computer Use", None),
            ("dsh-cua-windows", None),
        ] {
            assert!(protected_app_identity(name, bundle, None, None), "{name}");
        }
        assert!(protected_app_identity(
            "Something",
            None,
            Some("/Applications/Neha.app/Contents/MacOS/Neha"),
            None
        ));
        assert!(!protected_app_identity(
            "Safari",
            Some("com.apple.Safari"),
            Some("/Applications/Safari.app"),
            Some("com.apple.Safari")
        ));
        // Third-party Electron applications are ordinary targets: the old
        // prefix/path filter refused every one of them.
        for (name, bundle, path) in [
            (
                "Slack",
                Some("com.tinyspeck.slackmacgap"),
                Some("/Applications/Slack.app/Contents/MacOS/Slack"),
            ),
            (
                "Electron",
                None,
                Some(
                    "/Applications/SomeApp.app/Contents/Frameworks/Electron Framework.framework/Electron Framework",
                ),
            ),
            (
                "Nehanda",
                Some("com.example.nehanda"),
                Some("/Applications/Nehanda.app/Contents/MacOS/Nehanda"),
            ),
        ] {
            assert!(
                !protected_app_identity(name, bundle, path, None),
                "{name} must stay targetable"
            );
        }
    }
}
