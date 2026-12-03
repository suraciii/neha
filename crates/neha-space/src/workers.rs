//! Provisioning and lifecycle for worker-backed Hosted Computers.
//!
//! A containerized Hosted Space has no bubblewrap and no Docker socket. A
//! Supervisor owns the Docker API, creates one worker container per Hosted
//! Computer, and starts or stops it on this process's request. The Space
//! records the same Computer either way; only the runtime behind it changes.
//!
//! A worker gets a Computer token from the Space's private state. The token is
//! generated once, stored beside the record, and handed to the Supervisor with
//! a Workspace path relative to the deployment's data directory.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use serde_json::json;

use crate::diagnostics::scrub_error;
use crate::server::SpaceServer;

/// Returns the Supervisor's base URL when the deployment named a usable one.
fn supervisor_url_from_env() -> Option<String> {
    let value = std::env::var("NEHA_WORKER_SUPERVISOR_URL").ok()?;
    let value = value.trim().trim_end_matches('/');
    if value.is_empty() {
        return None;
    }
    let parsed = reqwest::Url::parse(value).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }

    Some(value.to_owned())
}

/// The environment settings of a worker-backed Hosted Space.
#[derive(Clone, Debug)]
pub struct WorkerConfig {
    supervisor_url: String,
    supervisor_token: String,
    space_id: Option<String>,
    public_host: Option<String>,
    always_on: bool,
    idle: Duration,
    desktops_per_user: u32,
    desktops_per_space: u32,
}

/// How long a manual Wake holds a Desktop awake without work.
///
/// Ten minutes covers a User who is reading the screen or about to connect;
/// the idle timer then takes over again.
const WAKE_HOLD: Duration = Duration::from_secs(10 * 60);

impl WorkerConfig {
    /// Reads the deployment's worker settings, when it has any.
    ///
    /// Without a Supervisor URL the Space keeps the process-local Hosted
    /// Computer runtime: a Local Space and the desktop app stay unchanged.
    pub fn from_env() -> Option<Self> {
        let supervisor_url = supervisor_url_from_env()?;
        let supervisor_token = std::env::var("NEHA_WORKER_SUPERVISOR_TOKEN").unwrap_or_default();
        let always_on = std::env::var("NEHA_WORKER_ALWAYS_ON")
            .map(|value| matches!(value.as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let idle = std::env::var("NEHA_WORKER_IDLE_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(600));
        let desktops_per_user = std::env::var("NEHA_DESKTOPS_PER_USER")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(3);
        let desktops_per_space = std::env::var("NEHA_DESKTOPS_PER_SPACE")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(10);

        Some(Self {
            supervisor_url,
            supervisor_token,
            space_id: None,
            public_host: None,
            always_on,
            idle,
            desktops_per_user,
            desktops_per_space,
        })
    }

    /// Builds settings for a test Space with an explicit Supervisor.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn for_test(
        supervisor_url: impl Into<String>,
        supervisor_token: impl Into<String>,
        always_on: bool,
        idle: Duration,
    ) -> Self {
        Self {
            supervisor_url: supervisor_url.into(),
            supervisor_token: supervisor_token.into(),
            space_id: None,
            public_host: None,
            always_on,
            idle,
            desktops_per_user: 3,
            desktops_per_space: 10,
        }
    }

    /// Binds this Space's workers to one hosted Space identifier.
    #[must_use]
    pub fn with_space(mut self, space_id: impl Into<String>) -> Self {
        self.space_id = Some(space_id.into());
        self
    }

    /// Sets the public Host a worker sends for its Space.
    #[must_use]
    pub fn with_public_host(mut self, host: impl Into<String>) -> Self {
        self.public_host = Some(host.into());
        self
    }

    /// Sets how many Desktops each User and the whole Space may hold.
    #[must_use]
    pub fn with_desktop_limits(mut self, per_user: u32, per_space: u32) -> Self {
        self.desktops_per_user = per_user;
        self.desktops_per_space = per_space;
        self
    }

    /// Returns how many Desktops each User and the whole Space may hold.
    #[must_use]
    pub fn desktop_limits(&self) -> (u32, u32) {
        (self.desktops_per_user, self.desktops_per_space)
    }

    /// Whether this deployment keeps Desktops awake.
    #[must_use]
    pub fn always_on(&self) -> bool {
        self.always_on
    }
}

/// The small internal API the Supervisor exposes.
struct SupervisorClient {
    client: reqwest::Client,
    base: String,
    token: String,
    space_id: Option<String>,
    public_host: Option<String>,
}

impl SupervisorClient {
    fn new(config: &WorkerConfig) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "the worker Supervisor client cannot be built".to_owned())?;

        Ok(Self {
            client,
            base: config.supervisor_url.clone(),
            token: config.supervisor_token.clone(),
            space_id: config.space_id.clone(),
            public_host: config.public_host.clone(),
        })
    }

    async fn create(&self, computer: Id, workspace: &str, token: &str) -> Result<(), String> {
        self.client
            .post(format!("{}/v1/workers", self.base))
            .bearer_auth(&self.token)
            .json(&json!({
                "computer": computer,
                "workspace": workspace,
                "space_id": self.space_id,
                "public_host": self.public_host,
                "token": token,
            }))
            .send()
            .await
            .map_err(|error| supervisor_failure("create", &error))?
            .error_for_status()
            .map_err(|error| supervisor_failure("create", &error))?;
        Ok(())
    }

    async fn start(&self, computer: Id) -> Result<(), String> {
        self.post(computer, "start").await
    }

    async fn stop(&self, computer: Id) -> Result<(), String> {
        self.post(computer, "stop").await
    }

    async fn delete(&self, computer: Id) -> Result<(), String> {
        let mut request = self
            .client
            .delete(format!("{}/v1/workers/{computer}", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = request
            .send()
            .await
            .map_err(|error| supervisor_failure("delete", &error))?;
        // The Supervisor answers 404 when the worker is already gone, which is
        // the state the caller asked for.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        response
            .error_for_status()
            .map_err(|error| supervisor_failure("delete", &error))?;
        Ok(())
    }

    async fn post(&self, computer: Id, action: &str) -> Result<(), String> {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/{action}", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        request
            .send()
            .await
            .map_err(|error| supervisor_failure(action, &error))?
            .error_for_status()
            .map_err(|error| supervisor_failure(action, &error))?;
        Ok(())
    }
}

/// Stops and removes every worker that belongs to one Space.
pub(crate) async fn stop_space_workers(
    config: &WorkerConfig,
    space_id: &str,
) -> Result<(), String> {
    let space_id = space_id
        .parse::<Id>()
        .map_err(|_| "the Space is not an identifier".to_owned())?;
    let client = SupervisorClient::new(config)?;
    let response = client
        .client
        .delete(format!("{}/v1/spaces/{space_id}/workers", client.base))
        .bearer_auth(&client.token)
        .send()
        .await
        .map_err(|error| supervisor_failure("delete Space workers", &error))?;
    if response.status() != reqwest::StatusCode::NO_CONTENT {
        return Err(format!(
            "the Supervisor delete Space workers request answered {}; an older Supervisor may not support it",
            response.status()
        ));
    }
    Ok(())
}

/// The lifecycle of a worker-backed Desktop as this Space knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerPhase {
    /// No worker is running.
    Asleep,
    /// A start was asked for and the channel is not up yet.
    Starting,
    /// The worker runs and its channel is up.
    Awake,
}

/// The one worker runtime a Space uses: the Supervisor client, each Desktop's
/// phase, and the manual holds that keep a Desktop awake without work.
pub struct WorkerRuntime {
    config: WorkerConfig,
    client: SupervisorClient,
    phases: Mutex<HashMap<Id, WorkerPhase>>,
    held_until: Mutex<HashMap<Id, Instant>>,
}

impl WorkerRuntime {
    /// Builds the runtime for a worker-backed Space.
    pub fn new(config: WorkerConfig) -> Result<Arc<Self>, String> {
        let client = SupervisorClient::new(&config)?;
        Ok(Arc::new(Self {
            config,
            client,
            phases: Mutex::new(HashMap::new()),
            held_until: Mutex::new(HashMap::new()),
        }))
    }

    /// Returns how many Desktops each User and the whole Space may hold.
    #[must_use]
    pub fn limits(&self) -> (u32, u32) {
        self.config.desktop_limits()
    }

    /// Whether this deployment keeps Desktops awake.
    #[must_use]
    pub fn always_on(&self) -> bool {
        self.config.always_on()
    }

    /// Returns the phase this Space last saw, or Asleep before it saw one.
    #[must_use]
    pub fn phase(&self, computer: Id) -> WorkerPhase {
        self.phases
            .lock()
            .ok()
            .and_then(|phases| phases.get(&computer).copied())
            .unwrap_or(WorkerPhase::Asleep)
    }

    /// Records the phase the manager observed.
    pub fn set_phase(&self, computer: Id, phase: WorkerPhase) {
        if let Ok(mut phases) = self.phases.lock() {
            phases.insert(computer, phase);
        }
    }

    /// Whether a manual Wake still holds this Desktop awake.
    #[must_use]
    pub fn held(&self, computer: Id) -> bool {
        self.held_until
            .lock()
            .ok()
            .and_then(|held| held.get(&computer).copied())
            .is_some_and(|until| Instant::now() < until)
    }

    /// Holds this Desktop awake for ten minutes without work.
    pub fn hold(&self, computer: Id) {
        if let Ok(mut held) = self.held_until.lock() {
            held.insert(computer, Instant::now() + WAKE_HOLD);
        }
    }

    /// Ends a manual hold.
    pub fn clear_hold(&self, computer: Id) {
        if let Ok(mut held) = self.held_until.lock() {
            held.remove(&computer);
        }
    }

    /// Creates a worker container. The manager owns creation; a User's Wake
    /// only starts an existing worker.
    async fn create(&self, computer: Id, workspace: &str, token: &str) -> Result<(), String> {
        self.client.create(computer, workspace, token).await
    }

    /// Starts a worker without a manual hold; the manager's tick uses it.
    async fn start(&self, computer: Id) -> Result<(), String> {
        self.client.start(computer).await
    }

    /// Holds a Desktop awake because a User asked, and marks it starting.
    ///
    /// The manager creates the worker on its next tick and starts it; waking
    /// before the worker exists therefore waits for the manager instead of
    /// asking the Supervisor to start a container it has not created.
    pub async fn wake(&self, computer: Id) -> Result<(), String> {
        self.hold(computer);
        self.set_phase(computer, WorkerPhase::Starting);
        Ok(())
    }

    /// Stops a Desktop and ends any manual hold.
    pub async fn stop(&self, computer: Id) -> Result<(), String> {
        self.clear_hold(computer);
        self.client.stop(computer).await?;
        self.set_phase(computer, WorkerPhase::Asleep);
        Ok(())
    }

    /// Removes a Desktop's worker. A worker the Supervisor no longer has is
    /// already in the state the caller asked for.
    pub async fn delete(&self, computer: Id) -> Result<(), String> {
        let result = self.client.delete(computer).await;
        if let Ok(mut phases) = self.phases.lock() {
            phases.remove(&computer);
        }
        self.clear_hold(computer);
        result
    }
}

/// A Supervisor failure without its display text.
///
/// Reqwest formats a custom HTTP reason phrase into its error, and a proxy or
/// Supervisor controls that phrase. Only the fixed operation and a status
/// code or transport class leave the Space.
fn supervisor_failure(operation: &str, error: &reqwest::Error) -> String {
    if let Some(status) = error.status() {
        return format!("the Supervisor {operation} request answered {status}");
    }
    if error.is_timeout() {
        return format!("the Supervisor {operation} request timed out");
    }
    if error.is_connect() {
        return format!("the Supervisor {operation} request could not connect");
    }
    format!("the Supervisor {operation} request failed")
}

/// Starts the background lifecycle manager for one worker-backed Space.
pub fn spawn(server: Arc<SpaceServer>, runtime: Arc<WorkerRuntime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let config = runtime.config.clone();
        let mut provisioned: HashSet<Id> = HashSet::new();
        let mut running: HashSet<Id> = HashSet::new();
        let mut last_active: HashMap<Id, Instant> = HashMap::new();
        let mut stopped: HashSet<Id> = HashSet::new();
        let mut warned: HashSet<Id> = HashSet::new();

        // This process has seen no worker yet: every Hosted Computer starts
        // the projection's life asleep until the manager starts it.
        for (computer, _) in snapshot(&server).0 {
            runtime.set_phase(computer, WorkerPhase::Asleep);
        }
        while !server.is_closed() {
            let (computers, active) = snapshot(&server);
            for (computer, workspace) in computers {
                if !provisioned.contains(&computer) {
                    match token_for(&server, computer).await {
                        Ok(token) => {
                            match supervised(
                                computer,
                                "create",
                                runtime.create(computer, &workspace, &token),
                            )
                            .await
                            {
                                Ok(()) => {
                                    provisioned.insert(computer);
                                }
                                Err(error) => warn_once(&mut warned, computer, &error),
                            }
                        }
                        Err(error) => warn_once(&mut warned, computer, &error),
                    }
                }
                if !provisioned.contains(&computer) {
                    continue;
                }
                let now = Instant::now();
                if config.always_on || active.contains(&computer) || runtime.held(computer) {
                    last_active.insert(computer, now);
                    stopped.remove(&computer);
                    match supervised(computer, "start", runtime.start(computer)).await {
                        Ok(()) => {
                            running.insert(computer);
                            runtime.set_phase(
                                computer,
                                if server.links.online(computer) {
                                    WorkerPhase::Awake
                                } else {
                                    WorkerPhase::Starting
                                },
                            );
                        }
                        Err(error) => {
                            runtime.set_phase(computer, WorkerPhase::Asleep);
                            // The container may have been removed outside this
                            // manager. Forget the provisioning so the next tick
                            // asks the Supervisor to create it again.
                            provisioned.remove(&computer);
                            running.remove(&computer);
                            stopped.remove(&computer);
                            warn_once(&mut warned, computer, &error);
                        }
                    }
                } else {
                    let since = *last_active.entry(computer).or_insert(now);
                    if !stopped.contains(&computer) && now.duration_since(since) >= config.idle {
                        match supervised(computer, "stop", runtime.stop(computer)).await {
                            Ok(()) => {
                                stopped.insert(computer);
                                running.remove(&computer);
                            }
                            Err(error) => {
                                provisioned.remove(&computer);
                                running.remove(&computer);
                                stopped.remove(&computer);
                                warn_once(&mut warned, computer, &error);
                            }
                        }
                    }
                }
            }
            server
                .workers_running
                .store(running.len() as u64, std::sync::atomic::Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

/// Returns the Hosted Computers and the Computers with active work.
fn snapshot(server: &SpaceServer) -> (Vec<(Id, String)>, HashSet<Id>) {
    let Ok(state) = server.state.lock() else {
        return (Vec::new(), HashSet::new());
    };
    let computers = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| {
            (
                computer.id,
                workspace_path(server.auth_mode.space_id(), computer.id),
            )
        })
        .collect();
    let active = active_computers(&state, &server.screens);

    (computers, active)
}

/// Returns the Workspace path the Supervisor mounts for one Computer.
fn workspace_path(space_id: Option<&str>, computer: Id) -> String {
    match space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{computer}"),
        None => format!("workspaces/{computer}"),
    }
}

/// Returns the Computers with work or a User's screen.
///
/// A run that is queued, running, or waiting keeps its Computer awake. So does
/// a screen a client watches, and a screen a User still holds inside the
/// reconnect grace: stopping the container would take the desktop away from a
/// User who is still using it, and the User's reconnect would find a fresh
/// desktop.
fn active_computers(state: &crate::state::State, screens: &crate::screens::Screens) -> HashSet<Id> {
    let watched: HashSet<Id> = screens
        .watched_bots()
        .into_iter()
        .map(|(computer, _)| computer)
        .collect();
    let held: HashSet<Id> = screens
        .held()
        .into_iter()
        .map(|(computer, _)| computer)
        .collect();
    let runs = state
        .runs
        .values()
        .filter(|run| {
            matches!(
                run.status,
                crate::state::RunStatus::Queued
                    | crate::state::RunStatus::Running
                    | crate::state::RunStatus::Waiting
            )
        })
        .filter_map(|run| {
            run.computer
                .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))
        })
        .collect::<HashSet<Id>>();

    runs.union(&watched).copied().chain(held).collect()
}

/// Reads or creates the one Computer token a worker keeps.
async fn token_for(server: &SpaceServer, computer: Id) -> Result<String, String> {
    let directory = server.home.root().join("state").join("workers");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("cannot create the worker state directory: {}", error.kind()))?;
    let path = directory.join(format!("{computer}.token"));
    match std::fs::read_to_string(&path) {
        Ok(token) if !token.trim().is_empty() => {
            server
                .identity
                .ensure_computer_token(computer, token.trim())
                .await
                .map_err(|_| "the worker identity cannot be saved".to_owned())?;
            Ok(token.trim().to_owned())
        }
        Ok(_) => {
            // An empty file cannot authenticate anything. Replace it instead
            // of creating a second name beside it.
            remove_unusable_token(&path)?;
            new_token(server, computer, &path).await
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            new_token(server, computer, &path).await
        }
        Err(error) => Err(format!("cannot read the worker token: {}", error.kind())),
    }
}

/// Removes an empty or truncated token file before a fresh one is written.
fn remove_unusable_token(path: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot replace the worker token: {}", error.kind())),
    }
}

async fn new_token(
    server: &SpaceServer,
    computer: Id,
    path: &std::path::Path,
) -> Result<String, String> {
    let token = crate::ticket::secret();
    write_private(path, token.as_bytes())?;
    server
        .identity
        .ensure_computer_token(computer, &token)
        .await
        .map_err(|_| "the worker identity cannot be saved".to_owned())?;
    Ok(token)
}

fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| format!("cannot write the worker token: {}", error.kind()))?;
        file.write_all(bytes)
            .map_err(|error| format!("cannot write the worker token: {}", error.kind()))
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
            .map_err(|error| format!("cannot write the worker token: {}", error.kind()))
    }
}

/// Runs one Supervisor request inside a span and records its outcome.
async fn supervised<F>(computer: Id, operation: &'static str, future: F) -> Result<(), String>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    use tracing::Instrument as _;

    let span = tracing::info_span!(
        target: "neha::worker",
        "worker.operation",
        computer_id = %computer,
        operation,
        otel.kind = "client",
    );
    let result = future.instrument(span.clone()).await;
    crate::metrics::install()
        .worker_operation(operation, if result.is_ok() { "ok" } else { "failed" });
    span.in_scope(|| match &result {
        Ok(()) => tracing::debug!(
            target: "neha::worker",
            event = "worker.operation",
            computer_id = %computer,
            operation,
            outcome = "ok",
            "a worker operation finished"
        ),
        Err(_) => tracing::warn!(
            target: "neha::worker",
            event = "worker.operation",
            computer_id = %computer,
            operation,
            outcome = "failed",
            "a worker operation failed"
        ),
    });
    result
}

fn warn_once(warned: &mut HashSet<Id>, computer: Id, error: &str) {
    if warned.insert(computer) {
        tracing::warn!(
            target: "neha::worker",
            event = "worker.fail",
            computer_id = %computer,
            operation = "worker",
            error_message = scrub_error(error).as_str(),
            "a worker operation failed"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::Router;
    use axum::http::{HeaderMap, Uri};
    use axum::routing::{delete, post};
    use neha::id::Id;
    use serde_json::{Value, json};

    use super::{
        SupervisorClient, WorkerConfig, active_computers, stop_space_workers, workspace_path,
    };
    use crate::screens::Screens;
    use crate::state::State;

    #[tokio::test]
    async fn a_hosted_worker_names_its_space() {
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = Arc::clone(&calls);
        let app = Router::new().route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().unwrap().push(body);
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());

        let space = "01a22190-0000-7000-8000-000000000000";
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            std::time::Duration::from_secs(1),
        )
        .with_space(space)
        .with_public_host("work.neha.test");
        let client = SupervisorClient::new(&config).unwrap();
        let computer = Id::new();
        client
            .create(
                computer,
                &format!("spaces/{space}/workspaces/{computer}"),
                "worker-token",
            )
            .await
            .unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["space_id"], json!(space));
        assert_eq!(calls[0]["public_host"], json!("work.neha.test"));
        assert_eq!(
            calls[0]["workspace"],
            json!(format!("spaces/{space}/workspaces/{computer}"))
        );
    }

    #[tokio::test]
    async fn deleting_space_workers_uses_the_batch_endpoint_and_requires_204() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let status = Arc::new(AtomicU16::new(404));
        let answer = Arc::clone(&status);
        let app = Router::new().route(
            "/v1/spaces/{space_id}/workers",
            delete(move |uri: Uri, headers: HeaderMap| {
                let recorded = Arc::clone(&recorded);
                let answer = Arc::clone(&answer);
                async move {
                    recorded.lock().unwrap().push((
                        uri.path().to_owned(),
                        headers
                            .get(reqwest::header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                    ));
                    reqwest::StatusCode::from_u16(answer.load(Ordering::Relaxed)).unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            std::time::Duration::from_secs(1),
        );
        let space = "01a22190-0000-7000-8000-000000000000";

        status.store(204, Ordering::Relaxed);
        stop_space_workers(&config, space).await.unwrap();
        status.store(404, Ordering::Relaxed);
        assert!(stop_space_workers(&config, space).await.is_err());
        status.store(502, Ordering::Relaxed);
        assert!(stop_space_workers(&config, space).await.is_err());

        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for (path, authorization) in calls.iter() {
            assert_eq!(path, &format!("/v1/spaces/{space}/workers"));
            assert_eq!(authorization.as_deref(), Some("Bearer secret"));
        }
    }

    #[test]
    fn a_hosted_workspace_is_namespaced_to_its_space() {
        let computer = Id::new();
        assert_eq!(
            workspace_path(Some("01a22190-0000-7000-8000-000000000000"), computer),
            format!("spaces/01a22190-0000-7000-8000-000000000000/workspaces/{computer}")
        );
        assert_eq!(
            workspace_path(None, computer),
            format!("workspaces/{computer}")
        );
    }

    #[test]
    fn a_held_screen_keeps_its_computer_active_through_the_grace() {
        let state = State::default();
        let screens = Screens::default();
        let (computer, bot, account) = (Id::new(), Id::new(), Id::new());

        // A User takes the screen and their viewer leaves: no viewer and no
        // run remain, but the screen still waits for its account.
        let viewer = screens.open(computer, bot, account);
        screens.claim(&viewer.session).expect("the screen is free");
        screens.close(&viewer.session).expect("the session ends");
        assert!(screens.watched_bots().is_empty(), "no viewer remains");
        assert!(state.runs.is_empty(), "no run works on the Computer");
        assert!(
            active_computers(&state, &screens).contains(&computer),
            "a screen held inside the grace is demand: its desktop must stay up"
        );

        // The grace runs out: the screen goes back to its Bots, and the
        // Computer is no longer kept awake by it.
        let deadline = screens
            .grace_deadline(computer, bot)
            .expect("the grace runs");
        assert!(
            screens.expire(computer, bot, account, deadline).is_some(),
            "the grace expires"
        );
        assert!(
            !active_computers(&state, &screens).contains(&computer),
            "after the grace the Computer has no demand left"
        );
    }
}
