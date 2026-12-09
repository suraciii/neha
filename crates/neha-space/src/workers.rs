//! Provisioning and lifecycle for worker-backed Hosted Computers.
//!
//! A containerized Hosted Space has no bubblewrap and no Docker socket. A
//! Supervisor owns the Docker API, creates one worker container per Hosted
//! Computer, and starts or stops it on this process's request. The Space
//! records the same Computer either way; only the runtime behind it changes.
//!
//! A worker gets a Computer token from the Space's sealed database state. The
//! token is generated once and handed to the Supervisor with a Workspace path
//! relative to the deployment's data directory.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::cluster::{CreateWorkerRequest, ResetAcceptedResponse, ResetState, ResetStatusResponse};
use neha::id::Id;

use crate::diagnostics::scrub_error;
use crate::server::SpaceServer;
use crate::state::SharedRuntime;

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

/// Returns whether the Operator explicitly disabled the Worker subsystem.
pub(crate) fn workers_disabled_from_env() -> bool {
    std::env::var("NEHA_WORKERS_DISABLED")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

/// The environment settings of a worker-backed Hosted Space.
#[derive(Clone, Debug)]
pub struct WorkerConfig {
    supervisor_url: String,
    supervisor_token: String,
    space_id: Option<String>,
    public_host: Option<String>,
    image: Option<String>,
    reset_lost_window: Duration,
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

/// Total attempts for a mutating Supervisor request, including the first.
const SUPERVISOR_ATTEMPTS: usize = 4;
const SUPERVISOR_RETRY_BASE: Duration = Duration::from_millis(25);
const SUPERVISOR_RETRY_MAX: Duration = Duration::from_millis(250);
#[cfg(not(test))]
const RESET_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(test)]
const RESET_TIMEOUT: Duration = Duration::from_millis(150);
#[cfg(test)]
const DEFAULT_RESET_LOST_WINDOW: Duration = Duration::from_millis(50);
#[cfg(not(test))]
const DEFAULT_RESET_LOST_WINDOW: Duration = Duration::from_secs(30);
const RESET_POLL_BASE: Duration = Duration::from_millis(50);
const RESET_POLL_MAX: Duration = Duration::from_millis(500);

impl WorkerConfig {
    /// Reads the deployment's worker settings, when it has any.
    ///
    /// Without a Supervisor URL the Space keeps the process-local Hosted
    /// Computer runtime: a Local Space and the desktop app stay unchanged.
    /// An explicit `NEHA_WORKERS_DISABLED=true` wins over a URL that is also
    /// present: the two settings are mutually exclusive, and the disabled
    /// value must never let a stray URL widen the deployment's policy.
    pub fn from_env() -> Option<Self> {
        if workers_disabled_from_env() {
            return None;
        }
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
        let image = std::env::var("NEHA_WORKER_IMAGE")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        Some(Self {
            supervisor_url,
            supervisor_token,
            space_id: None,
            public_host: None,
            image,
            reset_lost_window: DEFAULT_RESET_LOST_WINDOW,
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
            image: None,
            reset_lost_window: DEFAULT_RESET_LOST_WINDOW,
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

    /// Sets the target Worker image tag sent to the Supervisor.
    #[must_use]
    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image = Some(image.into());
        self
    }

    /// Sets how long a reset may remain absent before the Supervisor is
    /// considered to have lost it. Tests use a short deterministic window.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_reset_lost_window(mut self, window: Duration) -> Self {
        self.reset_lost_window = window;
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
    client: Arc<reqwest::Client>,
    base: String,
    token: String,
    space_id: Option<String>,
    public_host: Option<String>,
    image: Option<String>,
    reset_lost_window: Duration,
}

/// A reset outcome the Space can classify as safe or still unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetError {
    /// The Supervisor gave a final answer; the local reset mark may be cleared.
    Definitive(String),
    /// The request may still be running; the local reset mark must remain.
    Unknown(String),
}

#[derive(Clone, Copy, Debug)]
struct ResetStatus {
    state: ResetState,
    generation: u64,
}

#[derive(Debug)]
enum ResetStatusError {
    Unavailable,
    Invalid,
}

#[derive(Clone, Debug)]
struct ResetTracking {
    op_id: Id,
    computer: Id,
    before: u64,
    target: Option<u64>,
    started: tokio::time::Instant,
    unreadable_since: Option<tokio::time::Instant>,
    none_since: Option<tokio::time::Instant>,
    saw_running: bool,
    foreground: bool,
}

#[derive(Debug)]
enum ResetPostOutcome {
    Accepted(u64),
    Rejected(ResetError),
    Unknown,
}

#[derive(Debug)]
enum ResetPoll {
    Complete,
    Failed(ResetError),
    Released,
    Pending,
    Unavailable,
    Invalid(ResetError),
}

impl ResetError {
    /// Returns the actionable message for the caller.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Definitive(message) | Self::Unknown(message) => message,
        }
    }

    /// Whether the Supervisor's result is still unknown.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

impl std::fmt::Display for ResetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ResetError {}

impl SupervisorClient {
    #[cfg(test)]
    fn new(config: &WorkerConfig) -> Result<Self, String> {
        Self::with_http(config, Arc::new(build_http_client()?))
    }

    fn with_http(config: &WorkerConfig, client: Arc<reqwest::Client>) -> Result<Self, String> {
        Ok(Self {
            client,
            base: config.supervisor_url.clone(),
            token: config.supervisor_token.clone(),
            space_id: config.space_id.clone(),
            public_host: config.public_host.clone(),
            image: config.image.clone(),
            reset_lost_window: config.reset_lost_window,
        })
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(test)]
    fn http_for_test(&self) -> &Arc<reqwest::Client> {
        &self.client
    }

    async fn create(
        &self,
        computer: Id,
        workspace: &str,
        token: &str,
        epoch: u64,
    ) -> Result<(), String> {
        let body = CreateWorkerRequest {
            computer: computer.to_string(),
            workspace: workspace.to_owned(),
            space_id: self.space_id.clone(),
            public_host: self.public_host.clone(),
            token: token.to_owned(),
            image: self.image.clone(),
        };
        let request = self
            .client
            .post(format!("{}/v1/workers", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .json(&body);
        let response = self.send("create", request).await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure("create", response).await)
        }
    }

    async fn start(&self, computer: Id, epoch: u64) -> Result<(), String> {
        self.post(computer, "start", epoch).await
    }

    async fn stop(&self, computer: Id, epoch: u64) -> Result<(), String> {
        self.post(computer, "stop", epoch).await
    }

    async fn delete(&self, computer: Id, epoch: u64) -> Result<(), String> {
        let mut request = self
            .client
            .delete(format!("{}/v1/workers/{computer}", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self.send("delete", request).await?;
        // The Supervisor answers 404 when the worker is already gone, which is
        // the state the caller asked for.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if response.status().is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure("delete", response).await)
        }
    }

    async fn reset_status(&self, computer: Id) -> Result<ResetStatus, ResetStatusError> {
        let mut request = self
            .client
            .get(format!("{}/v1/workers/{computer}/reset", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self
            .send("read reset", request)
            .await
            .map_err(|_| ResetStatusError::Unavailable)?;
        if !response.status().is_success() {
            return Err(ResetStatusError::Unavailable);
        }
        // The Supervisor protocol answers an object. Serde would also accept a
        // positional array for a derived struct, which the previous explicit
        // field reads refused; keep that refusal so a malformed reply cannot
        // settle a reset.
        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|_| ResetStatusError::Invalid)?;
        if !value.is_object() || !value.get("state").is_some_and(serde_json::Value::is_string) {
            return Err(ResetStatusError::Invalid);
        }
        let status: ResetStatusResponse =
            serde_json::from_value(value).map_err(|_| ResetStatusError::Invalid)?;
        Ok(ResetStatus {
            state: status.state,
            generation: status.generation,
        })
    }

    async fn poll_reset(&self, computer: Id, tracking: &mut ResetTracking) -> ResetPoll {
        let now = tokio::time::Instant::now();
        let status = match self.reset_status(computer).await {
            Ok(status) => status,
            Err(ResetStatusError::Unavailable) => {
                tracking.none_since = None;
                let since = *tracking.unreadable_since.get_or_insert(now);
                return if !tracking.saw_running
                    && now.duration_since(since) >= self.reset_lost_window
                {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor lost the reset; reset again".to_owned(),
                    ))
                } else {
                    ResetPoll::Unavailable
                };
            }
            Err(ResetStatusError::Invalid) => {
                tracking.none_since = None;
                let error = ResetError::Unknown("the Supervisor reset state is invalid".to_owned());
                let since = *tracking.unreadable_since.get_or_insert(now);
                return if !tracking.saw_running
                    && now.duration_since(since) >= self.reset_lost_window
                {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor lost the reset; reset again".to_owned(),
                    ))
                } else {
                    ResetPoll::Invalid(error)
                };
            }
        };
        tracking.unreadable_since = None;
        if status.state == ResetState::None {
            tracking.none_since.get_or_insert(now);
        } else {
            tracking.none_since = None;
        }
        if status.generation < tracking.before {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        if status.state == ResetState::None
            && tracking
                .none_since
                .is_some_and(|since| now.duration_since(since) >= self.reset_lost_window)
        {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        let matches_target = match tracking.target {
            Some(target) => status.generation == target,
            None => status.generation > tracking.before,
        };
        if matches_target {
            return match status.state {
                ResetState::Complete => ResetPoll::Complete,
                ResetState::Failed => ResetPoll::Failed(ResetError::Definitive(
                    "the reset failed; reset again".to_owned(),
                )),
                ResetState::None => ResetPoll::Pending,
                ResetState::Running => {
                    tracking.saw_running = true;
                    ResetPoll::Pending
                }
            };
        }
        let acceptable_newer = match tracking.target {
            Some(target) => status.generation > target,
            None => status.generation > tracking.before,
        };
        if acceptable_newer {
            return match status.state {
                ResetState::Complete | ResetState::Failed if tracking.target.is_some() => {
                    ResetPoll::Released
                }
                ResetState::Complete => ResetPoll::Complete,
                ResetState::Failed => ResetPoll::Failed(ResetError::Definitive(
                    "the reset failed; reset again".to_owned(),
                )),
                ResetState::None => ResetPoll::Pending,
                ResetState::Running => {
                    tracking.saw_running = true;
                    ResetPoll::Pending
                }
            };
        }
        if !tracking.saw_running && now.duration_since(tracking.started) >= self.reset_lost_window {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        ResetPoll::Pending
    }

    async fn post_reset(&self, computer: Id, epoch: u64) -> ResetPostOutcome {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/reset", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let mut maybe_accepted = false;
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let Some(request) = request.try_clone() else {
                return ResetPostOutcome::Unknown;
            };
            let response = match request.send().await {
                Ok(response) => response,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            let status = response.status();
            if matches!(
                status,
                reqwest::StatusCode::SERVICE_UNAVAILABLE | reqwest::StatusCode::TOO_MANY_REQUESTS
            ) {
                maybe_accepted = true;
                if attempt == SUPERVISOR_ATTEMPTS {
                    return ResetPostOutcome::Unknown;
                }
                let mut wait = delay;
                if let Some(retry_after) = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                {
                    wait = wait.max(Duration::from_secs(retry_after).min(Duration::from_secs(5)));
                }
                tokio::time::sleep(wait).await;
                delay = (delay * 2).min(SUPERVISOR_RETRY_MAX);
                continue;
            }
            if maybe_accepted
                && matches!(
                    status,
                    reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::CONFLICT
                )
            {
                return ResetPostOutcome::Unknown;
            }
            if status.is_server_error() {
                return ResetPostOutcome::Unknown;
            }
            if !status.is_success() {
                return ResetPostOutcome::Rejected(ResetError::Definitive(
                    supervisor_response_failure("reset", response).await,
                ));
            }
            // An accepted reset is an object; a positional array is malformed,
            // and the outcome must stay unknown exactly as before.
            let value: serde_json::Value = match response.json().await {
                Ok(value) => value,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            if !value.is_object() {
                return ResetPostOutcome::Unknown;
            }
            let accepted: ResetAcceptedResponse = match serde_json::from_value(value) {
                Ok(accepted) => accepted,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            return ResetPostOutcome::Accepted(accepted.generation);
        }
        ResetPostOutcome::Unknown
    }

    async fn wait_for_reset(
        &self,
        computer: Id,
        tracking: &mut ResetTracking,
    ) -> Result<(), ResetError> {
        let mut delay = RESET_POLL_BASE;
        loop {
            match self.poll_reset(computer, tracking).await {
                ResetPoll::Complete => return Ok(()),
                ResetPoll::Failed(error) => return Err(error),
                ResetPoll::Released => {
                    return Err(ResetError::Unknown(
                        "a newer reset generation replaced this operation".to_owned(),
                    ));
                }
                ResetPoll::Invalid(error) => return Err(error),
                ResetPoll::Pending | ResetPoll::Unavailable => {}
            }
            let remaining = RESET_TIMEOUT.saturating_sub(tracking.started.elapsed());
            if remaining.is_zero() {
                return Err(ResetError::Unknown(
                    "the Supervisor reset did not finish; retry the reset".to_owned(),
                ));
            }
            tokio::time::sleep(delay.min(remaining)).await;
            delay = (delay * 2).min(RESET_POLL_MAX);
        }
    }

    #[cfg(test)]
    async fn reset(&self, computer: Id, epoch: u64) -> Result<(), ResetError> {
        let before = match self.reset_status(computer).await {
            Ok(status) => status.generation,
            Err(_) => {
                return Err(ResetError::Definitive(
                    "cannot read the Supervisor reset generation; reset again".to_owned(),
                ));
            }
        };
        let mut tracking = ResetTracking {
            op_id: Id::new(),
            computer,
            before,
            target: None,
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: true,
        };
        match self.post_reset(computer, epoch).await {
            ResetPostOutcome::Accepted(target) => tracking.target = Some(target),
            ResetPostOutcome::Rejected(error) => return Err(error),
            ResetPostOutcome::Unknown => {
                return Err(ResetError::Unknown(
                    "the Supervisor reset request was not confirmed".to_owned(),
                ));
            }
        }
        self.wait_for_reset(computer, &mut tracking).await
    }

    async fn post(&self, computer: Id, action: &str, epoch: u64) -> Result<(), String> {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/{action}", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self.send(action, request).await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure(action, response).await)
        }
    }

    /// Retries only the Supervisor's bounded transient failures. A 409 or 400
    /// is final; the caller needs its status and body to act on it.
    async fn send(
        &self,
        operation: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, String> {
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let request = request
                .try_clone()
                .ok_or_else(|| "the Supervisor request cannot be retried".to_owned())?;
            let response = request
                .send()
                .await
                .map_err(|error| supervisor_failure(operation, &error))?;
            let retryable = matches!(
                response.status(),
                reqwest::StatusCode::SERVICE_UNAVAILABLE | reqwest::StatusCode::TOO_MANY_REQUESTS
            );
            if !retryable || attempt == SUPERVISOR_ATTEMPTS {
                return Ok(response);
            }
            let mut wait = delay;
            if let Some(retry_after) = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
            {
                wait = wait.max(Duration::from_secs(retry_after).min(Duration::from_secs(5)));
            }
            tokio::time::sleep(wait).await;
            delay = (delay * 2).min(SUPERVISOR_RETRY_MAX);
        }
        unreachable!("the retry loop returns on its final attempt")
    }
}

/// Stops and removes every worker that belongs to one Space.
pub(crate) async fn stop_space_workers(
    config: &WorkerConfig,
    http: Arc<reqwest::Client>,
    space_id: &str,
    keep_data: bool,
    epoch: u64,
) -> Result<(), String> {
    let space_id = space_id
        .parse::<Id>()
        .map_err(|_| "the Space is not an identifier".to_owned())?;
    let client = SupervisorClient::with_http(config, http)?;
    let response = client
        .client
        .delete(format!("{}/v1/spaces/{space_id}/workers", client.base))
        .bearer_auth(&client.token)
        .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
        .query(&[("keep_data", if keep_data { "true" } else { "false" })]);
    let response = client.send("delete Space workers", response).await?;
    if response.status() != reqwest::StatusCode::NO_CONTENT {
        return Err(supervisor_response_failure("delete Space workers", response).await);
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
    epoch: AtomicU64,
    resets: Mutex<HashMap<Id, ResetTracking>>,
    phases: Mutex<HashMap<Id, WorkerPhase>>,
    held_until: Mutex<HashMap<Id, Instant>>,
    /// Computers whose Worker stopped and must be compared with the current
    /// image and resources before it starts again.
    reconcile: Mutex<HashSet<Id>>,
}

impl WorkerRuntime {
    /// Builds the runtime for a worker-backed Space.
    pub fn new(config: WorkerConfig) -> Result<Arc<Self>, String> {
        Self::with_http(config, Arc::new(build_http_client()?))
    }

    /// Builds one Space's worker state around an existing connection pool.
    pub(crate) fn with_http(
        config: WorkerConfig,
        http: Arc<reqwest::Client>,
    ) -> Result<Arc<Self>, String> {
        let client = SupervisorClient::with_http(&config, http)?;
        Ok(Arc::new(Self {
            config,
            client,
            epoch: AtomicU64::new(0),
            resets: Mutex::new(HashMap::new()),
            phases: Mutex::new(HashMap::new()),
            held_until: Mutex::new(HashMap::new()),
            reconcile: Mutex::new(HashSet::new()),
        }))
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(test)]
    pub(crate) fn http_for_test(&self) -> &Arc<reqwest::Client> {
        self.client.http_for_test()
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

    /// Returns the fencing epoch sent with every mutating Supervisor request.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Records the fencing epoch acquired by this Space's lease.
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::Relaxed);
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
        self.client
            .create(computer, workspace, token, self.epoch())
            .await
    }

    /// Starts a worker without a manual hold; the manager's tick uses it.
    async fn start(&self, computer: Id) -> Result<(), String> {
        self.client.start(computer, self.epoch()).await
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
        self.client.stop(computer, self.epoch()).await?;
        self.set_phase(computer, WorkerPhase::Asleep);
        // Every stop goes through here, each for a container that may predate
        // the current image or resources. The next start compares it again.
        self.mark_reconcile(computer);
        Ok(())
    }

    /// Marks a stopped Worker for reconciliation before its next start.
    fn mark_reconcile(&self, computer: Id) {
        if let Ok(mut pending) = self.reconcile.lock() {
            pending.insert(computer);
        }
    }

    /// Whether a stopped Worker still needs to be compared with the Supervisor.
    #[must_use]
    pub fn reconcile_pending(&self, computer: Id) -> bool {
        self.reconcile
            .lock()
            .map(|pending| pending.contains(&computer))
            .unwrap_or(false)
    }

    /// Clears the mark after the Supervisor reconciled the Worker.
    fn reconciled(&self, computer: Id) {
        if let Ok(mut pending) = self.reconcile.lock() {
            pending.remove(&computer);
        }
    }

    /// Removes a Desktop's worker. A worker the Supervisor no longer has is
    /// already in the state the caller asked for.
    pub(crate) async fn delete(&self, computer: Id, runtime: &SharedRuntime) -> Result<(), String> {
        let result = self.client.delete(computer, self.epoch()).await;
        if result.is_ok() {
            self.forget_resets(computer);
            self.reconciled(computer);
            if let Ok(mut runtime) = runtime.lock() {
                runtime.end_reset(computer);
            }
            if let Ok(mut phases) = self.phases.lock() {
                phases.remove(&computer);
            }
            self.clear_hold(computer);
        }
        result
    }

    /// Clears a Worker's Workspace and waits until the Supervisor reports it
    /// complete. The Docker Supervisor answers synchronously; Kubernetes
    /// accepts the request and completes a cleanup Job in the background.
    pub async fn reset(&self, computer: Id) -> Result<(), ResetError> {
        let before = match self.client.reset_status(computer).await {
            Ok(status) => status.generation,
            Err(_) => {
                return Err(ResetError::Definitive(
                    "cannot read the Supervisor reset generation; reset again".to_owned(),
                ));
            }
        };
        let op_id = Id::new();
        let mut tracking = ResetTracking {
            op_id,
            computer,
            before,
            target: None,
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: true,
        };
        if let Ok(mut resets) = self.resets.lock() {
            resets.insert(op_id, tracking.clone());
        }
        let result = match self.client.post_reset(computer, self.epoch()).await {
            ResetPostOutcome::Accepted(target) => {
                tracking.target = Some(target);
                self.set_reset_target(op_id, target);
                self.client.wait_for_reset(computer, &mut tracking).await
            }
            ResetPostOutcome::Rejected(error) => Err(error),
            ResetPostOutcome::Unknown => Err(ResetError::Unknown(
                "the Supervisor reset request was not confirmed".to_owned(),
            )),
        };
        self.save_reset_tracking(&tracking);
        if matches!(&result, Err(error) if error.is_unknown()) {
            self.handoff_reset(op_id);
        } else {
            self.forget_reset(computer, op_id);
        }
        result
    }

    fn set_reset_target(&self, op_id: Id, target: u64) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(tracking) = resets.get_mut(&op_id)
        {
            tracking.target = Some(target);
        }
    }

    fn save_reset_tracking(&self, tracking: &ResetTracking) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(current) = resets.get_mut(&tracking.op_id)
            && current.computer == tracking.computer
        {
            *current = tracking.clone();
        }
    }

    fn handoff_reset(&self, op_id: Id) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(tracking) = resets.get_mut(&op_id)
        {
            tracking.foreground = false;
        }
    }

    fn forget_reset(&self, computer: Id, op_id: Id) {
        if let Ok(mut resets) = self.resets.lock()
            && resets
                .get(&op_id)
                .is_some_and(|tracking| tracking.op_id == op_id && tracking.computer == computer)
        {
            resets.remove(&op_id);
        }
    }

    fn forget_resets(&self, computer: Id) {
        if let Ok(mut resets) = self.resets.lock() {
            resets.retain(|_, tracking| tracking.computer != computer);
        }
    }

    /// Resolves a reset whose original command returned an unknown result.
    async fn reconcile_reset(&self, server: &SpaceServer, computer: Id) {
        let tracking = self.resets.lock().ok().and_then(|resets| {
            resets
                .values()
                .filter(|tracking| tracking.computer == computer && !tracking.foreground)
                .max_by_key(|tracking| tracking.started)
                .cloned()
        });
        let Some(mut tracking) = tracking else {
            return;
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        let outcome = match self.client.poll_reset(computer, &mut tracking).await {
            ResetPoll::Complete => Some(Ok(())),
            ResetPoll::Released => Some(Err(
                "a newer reset generation replaced this operation".to_owned()
            )),
            ResetPoll::Failed(error) if !error.is_unknown() => {
                Some(Err(error.message().to_owned()))
            }
            ResetPoll::Failed(_)
            | ResetPoll::Invalid(_)
            | ResetPoll::Pending
            | ResetPoll::Unavailable => None,
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        self.save_reset_tracking(&tracking);
        let Some(outcome) = outcome else {
            return;
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        if let Ok(mut runtime) = server.runtime.lock() {
            runtime.end_reset(computer);
        }
        self.forget_reset(computer, tracking.op_id);
        server.runs.wake_all_deps(&server.run_deps());
        match outcome {
            Ok(()) => tracing::info!(
                target: "neha::worker",
                event = "worker.reset.recovered",
                computer_id = %computer,
                "a Worker reset completed after an unknown result"
            ),
            Err(error) => tracing::warn!(
                target: "neha::worker",
                event = "worker.reset.recovery_failed",
                computer_id = %computer,
                error_message = scrub_error(&error).as_str(),
                "a Worker reset could not be confirmed; the Computer is available again"
            ),
        }
    }

    fn is_current_reset(&self, computer: Id, op_id: Id) -> bool {
        self.resets.lock().ok().is_some_and(|resets| {
            resets
                .values()
                .filter(|tracking| tracking.computer == computer)
                .max_by_key(|tracking| tracking.started)
                .is_some_and(|tracking| tracking.op_id == op_id)
        })
    }

    fn tracked_reset_computers(&self) -> Vec<Id> {
        self.resets
            .lock()
            .ok()
            .map(|resets| {
                resets
                    .values()
                    .map(|tracking| tracking.computer)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }
}

/// Builds the Worker Supervisor pool with its standalone timeout policy.
pub(crate) fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "the worker Supervisor client cannot be built".to_owned())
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

/// Formats a non-success answer without trusting an arbitrary reason phrase.
async fn supervisor_response_failure(operation: &str, response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("error").cloned())
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or(body);
    let summary = scrub_error(&detail);
    if summary.trim().is_empty() {
        format!("the Supervisor {operation} request answered {status}")
    } else {
        format!(
            "the Supervisor {operation} request answered {status}: {}",
            summary.trim()
        )
    }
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
            let mut resetting: Vec<Id> = server
                .runtime
                .lock()
                .map(|runtime| runtime.resetting_computers.iter().copied().collect())
                .unwrap_or_default();
            resetting.extend(runtime.tracked_reset_computers());
            resetting.sort_unstable();
            resetting.dedup();
            for computer in resetting {
                if server.is_closed() {
                    return;
                }
                runtime.reconcile_reset(&server, computer).await;
            }
            let (computers, active) = snapshot(&server);
            for (computer, workspace) in computers {
                if server.is_closed() {
                    return;
                }
                let mut created_now = false;
                if !provisioned.contains(&computer) {
                    match token_for(&server, computer).await {
                        Ok(token) => {
                            if server.is_closed() {
                                return;
                            }
                            match supervised(
                                computer,
                                "create",
                                runtime.create(computer, &workspace, &token),
                            )
                            .await
                            {
                                Ok(()) => {
                                    provisioned.insert(computer);
                                    created_now = true;
                                }
                                Err(error) => warn_once(&mut warned, computer, &error),
                            }
                        }
                        Err(error) => warn_once(&mut warned, computer, &error),
                    }
                }
                if server.is_closed() {
                    return;
                }
                if !provisioned.contains(&computer) {
                    continue;
                }
                let now = Instant::now();
                if config.always_on || active.contains(&computer) || runtime.held(computer) {
                    last_active.insert(computer, now);
                    stopped.remove(&computer);
                    // A worker that slept may predate the current image or
                    // resources. Reconcile before the wake: the Supervisor
                    // reuses a matching container and replaces a stopped one
                    // on the same Workspace, so a rebuilt image reaches this
                    // Computer without touching its files.
                    // A stop can come from the manager, a User, or an Admin;
                    // `stop` marks the Computer either way. The mark survives
                    // a Wake that sets the phase to starting, so the next
                    // start always compares the container with the current
                    // image and resources.
                    let pending = runtime.reconcile_pending(computer);
                    if !created_now && (pending || !running.contains(&computer)) {
                        match token_for(&server, computer).await {
                            Ok(token) => {
                                if server.is_closed() {
                                    return;
                                }
                                if let Err(error) = supervised(
                                    computer,
                                    "ensure",
                                    runtime.create(computer, &workspace, &token),
                                )
                                .await
                                {
                                    runtime.set_phase(computer, WorkerPhase::Asleep);
                                    warn_once(&mut warned, computer, &error);
                                    continue;
                                }
                                if server.is_closed() {
                                    return;
                                }
                                runtime.reconciled(computer);
                            }
                            Err(error) => {
                                runtime.set_phase(computer, WorkerPhase::Asleep);
                                warn_once(&mut warned, computer, &error);
                                continue;
                            }
                        }
                    }
                    match supervised(computer, "start", runtime.start(computer)).await {
                        _ if server.is_closed() => return,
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
                            _ if server.is_closed() => return,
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
    let Ok(state) = server.state.read() else {
        return (Vec::new(), HashSet::new());
    };
    let Ok(runtime) = server.runtime.lock() else {
        return (Vec::new(), HashSet::new());
    };
    let computers = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| {
            (
                computer.id,
                runtime
                    .hosted_workspace(computer.id)
                    .map(|workspace| workspace.to_string_lossy().into_owned())
                    .unwrap_or_else(|| workspace_path(Some(&server.space_id), computer.id)),
            )
        })
        .collect();
    let active = active_computers(&state, &server.screens);

    (computers, active)
}

/// Returns the Workspace path the Supervisor mounts for one Computer.
pub(crate) fn workspace_path(space_id: Option<&str>, computer: Id) -> String {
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
    let token = server
        .secrets
        .worker_token(computer)
        .await
        .map_err(|error| format!("the worker credential is unavailable: {error}"))?;
    server
        .identity
        .ensure_computer_token(computer, &token)
        .await
        .map_err(|_| "the worker identity cannot be saved".to_owned())?;
    Ok(token)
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
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Json;
    use axum::Router;
    use axum::http::{HeaderMap, Uri};
    use axum::response::IntoResponse as _;
    use axum::routing::{delete, get, post};
    use neha::id::Id;
    use serde_json::{Value, json};

    use super::{
        ResetError, ResetPoll, ResetPostOutcome, ResetStatusError, ResetTracking, SupervisorClient,
        WorkerConfig, WorkerPhase, WorkerRuntime, active_computers, build_http_client, snapshot,
        stop_space_workers, workspace_path,
    };
    use crate::screens::Screens;
    use crate::state::SharedRuntime;
    use crate::state::State;

    #[tokio::test]
    async fn a_hosted_worker_names_its_space() {
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let epochs = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::clone(&calls);
        let recorded_epochs = Arc::clone(&epochs);
        let app = Router::new().route(
            "/v1/workers",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let recorded = Arc::clone(&recorded);
                let recorded_epochs = Arc::clone(&recorded_epochs);
                async move {
                    recorded.lock().unwrap().push(body);
                    recorded_epochs.lock().unwrap().push(
                        headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                    );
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
        .with_public_host("work.neha.test")
        .with_image("neha-worker:v11");
        let client = SupervisorClient::new(&config).unwrap();
        let computer = Id::new();
        client
            .create(
                computer,
                &format!("spaces/{space}/workspaces/{computer}"),
                "worker-token",
                0,
            )
            .await
            .unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["space_id"], json!(space));
        assert_eq!(calls[0]["public_host"], json!("work.neha.test"));
        assert_eq!(calls[0]["image"], json!("neha-worker:v11"));
        assert_eq!(
            calls[0]["workspace"],
            json!(format!("spaces/{space}/workspaces/{computer}"))
        );
        assert_eq!(epochs.lock().unwrap()[0], "0");
    }

    #[tokio::test]
    async fn a_runtime_sends_its_acquired_epoch() {
        let epochs = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::clone(&epochs);
        let app = Router::new().route(
            "/v1/workers/{computer}/stop",
            post(move |headers: HeaderMap| {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().unwrap().push(
                        headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                    );
                    axum::http::StatusCode::NO_CONTENT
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
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        assert_eq!(runtime.epoch(), 0);
        runtime.set_epoch(42);

        runtime.stop(Id::new()).await.unwrap();

        assert_eq!(epochs.lock().unwrap()[0], "42");
    }

    #[test]
    fn a_shared_pool_keeps_epoch_and_phase_per_space() {
        let http = Arc::new(build_http_client().unwrap());
        let first = WorkerRuntime::with_http(
            WorkerConfig::for_test(
                "http://127.0.0.1:1",
                "first-token",
                false,
                Duration::from_secs(1),
            ),
            Arc::clone(&http),
        )
        .unwrap();
        let second = WorkerRuntime::with_http(
            WorkerConfig::for_test(
                "http://127.0.0.1:2",
                "second-token",
                false,
                Duration::from_secs(1),
            ),
            http,
        )
        .unwrap();
        assert!(Arc::ptr_eq(first.http_for_test(), second.http_for_test()));

        let computer = Id::new();
        first.set_epoch(42);
        first.set_phase(computer, WorkerPhase::Awake);
        assert_eq!(second.epoch(), 0);
        assert_eq!(second.phase(computer), WorkerPhase::Asleep);
    }

    #[test]
    fn a_late_reset_completion_cannot_clear_a_newer_operation() {
        let config = WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let computer = Id::new();
        let old_op = Id::new();
        let new_op = Id::new();
        {
            let mut resets = runtime.resets.lock().unwrap();
            resets.insert(
                old_op,
                ResetTracking {
                    op_id: old_op,
                    computer,
                    before: 0,
                    target: Some(1),
                    started: tokio::time::Instant::now(),
                    unreadable_since: None,
                    none_since: None,
                    saw_running: false,
                    foreground: false,
                },
            );
            resets.insert(
                new_op,
                ResetTracking {
                    op_id: new_op,
                    computer,
                    before: 1,
                    target: Some(2),
                    started: tokio::time::Instant::now(),
                    unreadable_since: None,
                    none_since: None,
                    saw_running: false,
                    foreground: false,
                },
            );
        }

        runtime.forget_reset(computer, old_op);

        assert!(!runtime.resets.lock().unwrap().contains_key(&old_op));
        assert!(runtime.resets.lock().unwrap().contains_key(&new_op));
        assert!(!runtime.is_current_reset(computer, old_op));
        assert!(runtime.is_current_reset(computer, new_op));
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
                        uri.query().unwrap_or_default().to_owned(),
                        headers
                            .get(reqwest::header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                        headers
                            .get("x-neha-epoch")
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
        let http = Arc::new(build_http_client().unwrap());
        let space = "01a22190-0000-7000-8000-000000000000";

        status.store(204, Ordering::Relaxed);
        stop_space_workers(&config, Arc::clone(&http), space, true, 7)
            .await
            .unwrap();
        status.store(404, Ordering::Relaxed);
        assert!(
            stop_space_workers(&config, Arc::clone(&http), space, false, 7)
                .await
                .is_err()
        );
        status.store(502, Ordering::Relaxed);
        assert!(
            stop_space_workers(&config, http, space, true, 7)
                .await
                .is_err()
        );

        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for (path, _, authorization, epoch) in calls.iter() {
            assert_eq!(path, &format!("/v1/spaces/{space}/workers"));
            assert_eq!(authorization.as_deref(), Some("Bearer secret"));
            assert_eq!(epoch.as_deref(), Some("7"));
        }
        assert_eq!(calls[0].1, "keep_data=true");
        assert_eq!(calls[1].1, "keep_data=false");
        assert_eq!(calls[2].1, "keep_data=true");
    }

    struct CountingResolver {
        calls: Arc<AtomicUsize>,
        port: u16,
    }

    impl reqwest::dns::Resolve for CountingResolver {
        fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, self.port));
            Box::pin(async move {
                let addresses = vec![address];
                Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
            })
        }
    }

    #[tokio::test]
    async fn stopping_space_workers_uses_the_injected_http_pool() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().route(
            "/v1/spaces/{space_id}/workers",
            delete(|| async { reqwest::StatusCode::NO_CONTENT }),
        );
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://worker.test:{port}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let resolutions = Arc::new(AtomicUsize::new(0));
        let http = Arc::new(
            reqwest::Client::builder()
                .no_proxy()
                .dns_resolver(Arc::new(CountingResolver {
                    calls: Arc::clone(&resolutions),
                    port,
                }))
                .build()
                .unwrap(),
        );

        stop_space_workers(
            &config,
            http,
            "01a22190-0000-7000-8000-000000000000",
            true,
            7,
        )
        .await
        .unwrap();

        assert!(
            resolutions.load(Ordering::SeqCst) > 0,
            "the batch stop must use the injected client's resolver"
        );
    }

    #[tokio::test]
    async fn reset_polls_until_complete_without_an_epoch_on_status_reads() {
        let computer = Id::new();
        let space = "01a22190-0000-7000-8000-000000000000";
        let reads = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let posted = Arc::clone(&calls);
        let read_calls = Arc::clone(&calls);
        let read_count = Arc::clone(&reads);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            post(move |uri: Uri, headers: HeaderMap| {
                let posted = Arc::clone(&posted);
                async move {
                    posted.lock().unwrap().push((
                        "post".to_owned(),
                        uri.query().unwrap_or_default().to_owned(),
                        headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                    ));
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 1})),
                    )
                }
            })
            .get(move |uri: Uri, headers: HeaderMap| {
                let read_calls = Arc::clone(&read_calls);
                let read_count = Arc::clone(&read_count);
                async move {
                    read_calls.lock().unwrap().push((
                        "get".to_owned(),
                        uri.query().unwrap_or_default().to_owned(),
                        headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                    ));
                    let read = read_count.fetch_add(1, Ordering::SeqCst);
                    let (state, generation) = match read {
                        0 => ("none", 0),
                        1 => ("running", 1),
                        _ => ("complete", 1),
                    };
                    Json(json!({"state": state, "generation": generation}))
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
            Duration::from_secs(1),
        )
        .with_space(space);
        let client = SupervisorClient::new(&config).unwrap();

        client.reset(computer, 9).await.unwrap();

        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls[1],
            (
                "post".to_owned(),
                format!("space_id={space}"),
                "9".to_owned()
            )
        );
        assert_eq!(calls[0].0, "get");
        assert_eq!(calls[2].0, "get");
        assert_eq!(calls[2].1, format!("space_id={space}"));
        assert!(calls[2].2.is_empty(), "status reads carry no epoch");
        assert_eq!(calls[3].0, "get");
    }

    #[tokio::test]
    async fn a_failed_reset_is_actionable() {
        let computer = Id::new();
        let posts = Arc::new(AtomicUsize::new(0));
        let posted = Arc::clone(&posts);
        let generations = Arc::clone(&posts);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let posted = Arc::clone(&posted);
                    async move {
                        posted.fetch_add(1, Ordering::SeqCst);
                        (
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"generation": 1})),
                        )
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(move || {
                    let generations = Arc::clone(&generations);
                    async move {
                        let generation =
                            u64::try_from(generations.load(Ordering::SeqCst)).unwrap_or(0);
                        Json(json!({"state": "failed", "generation": generation}))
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
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        assert_eq!(
            client.reset(computer, 0).await.unwrap_err(),
            ResetError::Definitive("the reset failed; reset again".to_owned())
        );
    }

    #[tokio::test]
    async fn a_malformed_reset_reply_stays_unreadable() {
        let computer = Id::new();
        let body = Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
        let status_body = Arc::clone(&body);
        let accepted_body = Arc::clone(&body);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let accepted_body = Arc::clone(&accepted_body);
                async move {
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(accepted_body.lock().unwrap().clone()),
                    )
                }
            })
            .get(move || {
                let status_body = Arc::clone(&status_body);
                async move { Json(status_body.lock().unwrap().clone()) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        // Derived structs also accept a positional array, and the state enum
        // also accepts an object spelling. The Supervisor writes an object with
        // a string state; anything else must stay unreadable, as before.
        for malformed in [
            json!(["complete", 4]),
            json!({"state": {"complete": null}, "generation": 4}),
            json!({"state": "complete"}),
        ] {
            *body.lock().unwrap() = malformed.clone();
            assert!(
                matches!(
                    client.reset_status(computer).await,
                    Err(ResetStatusError::Invalid)
                ),
                "{malformed}"
            );
        }
        for malformed in [json!([4]), json!({"state": "complete"})] {
            *body.lock().unwrap() = malformed.clone();
            assert!(
                matches!(
                    client.post_reset(computer, 1).await,
                    ResetPostOutcome::Unknown
                ),
                "{malformed}"
            );
        }
    }

    #[tokio::test]
    async fn a_reused_generation_from_an_accepted_post_confirms_the_reset() {
        let computer = Id::new();
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 1})),
                    )
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "complete", "generation": 1})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        client.reset(computer, 0).await.unwrap();
    }

    #[tokio::test]
    async fn a_retryable_reset_post_is_accepted_after_retry_after() {
        let computer = Id::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        let posted = Arc::clone(&attempts);
        let generations = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let posted = Arc::clone(&posted);
                    async move {
                        if posted.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                [(axum::http::header::RETRY_AFTER, "0")],
                                Json(json!({"error": "not ready"})),
                            )
                                .into_response()
                        } else {
                            (
                                axum::http::StatusCode::ACCEPTED,
                                Json(json!({"generation": 1})),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(move || {
                    let generations = Arc::clone(&generations);
                    async move {
                        let generation = u64::try_from(generations.load(Ordering::SeqCst))
                            .unwrap_or(0)
                            .min(1);
                        Json(json!({"state": "complete", "generation": generation}))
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
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        client.reset(computer, 0).await.unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_conflict_after_a_transient_reset_post_remains_unknown() {
        let computer = Id::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        let posted = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let posted = Arc::clone(&posted);
                    async move {
                        if posted.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                [(axum::http::header::RETRY_AFTER, "0")],
                                Json(json!({"error": "not ready"})),
                            )
                                .into_response()
                        } else {
                            (
                                axum::http::StatusCode::CONFLICT,
                                Json(json!({"error": "a reset is already running"})),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "none", "generation": 0})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        let error = client.reset(computer, 0).await.unwrap_err();
        assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_reset_post_server_error_hands_off_for_coordination() {
        let computer = Id::new();
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({"error": "write may have landed"})),
                    )
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "none", "generation": 0})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        let error = client.reset(computer, 0).await.unwrap_err();
        assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
    }

    #[tokio::test]
    async fn a_newer_running_generation_keeps_the_reset_protected() {
        let computer = Id::new();
        let complete = Arc::new(AtomicUsize::new(0));
        let finished = Arc::clone(&complete);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let finished = Arc::clone(&finished);
                async move {
                    let state = if finished.load(Ordering::SeqCst) == 0 {
                        "running"
                    } else {
                        "complete"
                    };
                    Json(json!({"state": state, "generation": 2}))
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
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();
        let mut tracking = ResetTracking {
            op_id: Id::new(),
            computer,
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: false,
        };

        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Pending
        ));
        complete.store(1, Ordering::SeqCst);
        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Released
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_brief_read_failure_does_not_release_a_long_running_reset() {
        let computer = Id::new();
        let reads = Arc::new(AtomicUsize::new(0));
        let read_count = Arc::clone(&reads);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let read_count = Arc::clone(&read_count);
                async move {
                    match read_count.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            axum::http::StatusCode::OK,
                            Json(json!({"state": "running", "generation": 1})),
                        ),
                        1 => (
                            axum::http::StatusCode::BAD_GATEWAY,
                            Json(json!({"error": "brief"})),
                        ),
                        2 => (
                            axum::http::StatusCode::OK,
                            Json(json!({"state": "running", "generation": 1})),
                        ),
                        _ => (
                            axum::http::StatusCode::OK,
                            Json(json!({"state": "complete", "generation": 1})),
                        ),
                    }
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
            Duration::from_secs(1),
        )
        .with_reset_lost_window(Duration::from_millis(50));
        let client = SupervisorClient::new(&config).unwrap();
        let mut tracking = ResetTracking {
            op_id: Id::new(),
            computer,
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: false,
        };

        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Pending
        ));
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Unavailable
        ));
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Pending
        ));
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Complete
        ));
    }

    #[tokio::test]
    async fn persistent_unreadable_reset_state_is_released_as_lost() {
        let computer = Id::new();
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            get(|| async {
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error": "unavailable"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        )
        .with_reset_lost_window(Duration::from_millis(50));
        let client = SupervisorClient::new(&config).unwrap();
        let mut tracking = ResetTracking {
            op_id: Id::new(),
            computer,
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now() - Duration::from_millis(60),
            unreadable_since: Some(tokio::time::Instant::now() - Duration::from_millis(60)),
            none_since: None,
            saw_running: false,
            foreground: false,
        };

        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Failed(ResetError::Definitive(message))
                if message.contains("lost the reset")
        ));
    }

    #[tokio::test]
    async fn a_failed_delete_keeps_reset_tracking() {
        let computer = Id::new();
        let app = Router::new().route(
            "/v1/workers/{computer}",
            delete(|| async {
                (
                    axum::http::StatusCode::CONFLICT,
                    Json(json!({"error": "reset in progress"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let op_id = Id::new();
        runtime.resets.lock().unwrap().insert(
            op_id,
            ResetTracking {
                op_id,
                computer,
                before: 0,
                target: Some(1),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: false,
                foreground: false,
            },
        );
        let process = SharedRuntime::default();

        assert!(runtime.delete(computer, &process).await.is_err());
        assert!(runtime.resets.lock().unwrap().contains_key(&op_id));
    }

    #[tokio::test]
    async fn a_successful_delete_clears_reset_tracking_and_mark() {
        let computer = Id::new();
        let app = Router::new().route(
            "/v1/workers/{computer}",
            delete(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let op_id = Id::new();
        runtime.resets.lock().unwrap().insert(
            op_id,
            ResetTracking {
                op_id,
                computer,
                before: 0,
                target: Some(1),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: true,
                foreground: false,
            },
        );
        let process = SharedRuntime::default();
        process.lock().unwrap().begin_reset(computer);

        runtime.delete(computer, &process).await.unwrap();

        assert!(runtime.resets.lock().unwrap().is_empty());
        assert!(!process.lock().unwrap().is_resetting(computer));
    }

    #[tokio::test]
    async fn a_conflicting_reset_post_is_a_definitive_rejection() {
        let computer = Id::new();
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::CONFLICT,
                        Json(json!({"error": "stop the Worker before reset"})),
                    )
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "none", "generation": 0})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();

        let error = client.reset(computer, 0).await.unwrap_err();
        assert!(matches!(error, ResetError::Definitive(_)), "{error:?}");
        assert!(error.message().contains("409"), "{error}");
    }

    #[tokio::test]
    async fn a_timed_out_reset_post_hands_off_without_confirming_old_complete() {
        let computer = Id::new();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::clone(&release);
        let reads = Arc::new(AtomicUsize::new(0));
        let read_count = Arc::clone(&reads);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let gate = Arc::clone(&gate);
                    async move {
                        gate.notified().await;
                        axum::http::StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(move || {
                    let read_count = Arc::clone(&read_count);
                    async move {
                        let generation = if read_count.fetch_add(1, Ordering::SeqCst) == 0 {
                            0
                        } else {
                            1
                        };
                        Json(json!({"state": "complete", "generation": generation}))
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
            Duration::from_secs(1),
        );
        let mut client = SupervisorClient::new(&config).unwrap();
        client.client = Arc::new(
            reqwest::Client::builder()
                .timeout(Duration::from_millis(25))
                .build()
                .unwrap(),
        );

        let error = tokio::time::timeout(Duration::from_secs(1), client.reset(computer, 0))
            .await
            .expect("the reset status poll finishes")
            .unwrap_err();
        assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
        release.notify_one();
    }

    #[tokio::test]
    async fn an_old_complete_generation_does_not_confirm_a_new_reset() {
        let computer = Id::new();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::clone(&release);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let gate = Arc::clone(&gate);
                    async move {
                        gate.notified().await;
                        axum::http::StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "complete", "generation": 0})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let mut client = SupervisorClient::new(&config).unwrap();
        client.client = Arc::new(
            reqwest::Client::builder()
                .timeout(Duration::from_millis(25))
                .build()
                .unwrap(),
        );

        let error = tokio::time::timeout(Duration::from_secs(1), client.reset(computer, 0))
            .await
            .expect("the reset poll reaches its deadline")
            .unwrap_err();
        assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
        release.notify_one();
    }

    #[tokio::test]
    async fn a_temporary_reset_status_failure_is_retried() {
        let computer = Id::new();
        let reads = Arc::new(AtomicUsize::new(0));
        let read_count = Arc::clone(&reads);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 1})),
                    )
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(move || {
                    let read_count = Arc::clone(&read_count);
                    async move {
                        let read = read_count.fetch_add(1, Ordering::SeqCst);
                        match read {
                            0 => (
                                axum::http::StatusCode::OK,
                                Json(json!({"state": "none", "generation": 0})),
                            ),
                            1 | 2 => (
                                axum::http::StatusCode::BAD_GATEWAY,
                                Json(json!({"error": "temporary"})),
                            ),
                            _ => (
                                axum::http::StatusCode::OK,
                                Json(json!({"state": "complete", "generation": 1})),
                            ),
                        }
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
            Duration::from_secs(1),
        )
        .with_reset_lost_window(Duration::from_secs(1));
        let client = SupervisorClient::new(&config).unwrap();

        client.reset(computer, 0).await.unwrap();
    }

    #[tokio::test]
    async fn a_lost_reset_post_hands_off_for_manager_recovery() {
        let computer = Id::new();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::clone(&release);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}/reset",
                post(move || {
                    let gate = Arc::clone(&gate);
                    async move {
                        gate.notified().await;
                        axum::http::StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "none", "generation": 0})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let mut client = SupervisorClient::new(&config).unwrap();
        client.client = Arc::new(
            reqwest::Client::builder()
                .timeout(Duration::from_millis(25))
                .build()
                .unwrap(),
        );

        let error = client.reset(computer, 0).await.unwrap_err();
        assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
        release.notify_one();
    }

    #[tokio::test]
    async fn transient_supervisor_statuses_retry_and_terminal_errors_keep_their_body() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let counted_starts = Arc::clone(&starts);
        let counted_stops = Arc::clone(&stops);
        let app = Router::new().route(
            "/v1/workers/{computer}/{action}",
            post(
                move |axum::extract::Path((_computer, action)): axum::extract::Path<(
                    Id,
                    String,
                )>| {
                    let counted = Arc::clone(&counted);
                    let counted_starts = Arc::clone(&counted_starts);
                    let counted_stops = Arc::clone(&counted_stops);
                    async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        match action.as_str() {
                            "start" => {
                                let attempt = counted_starts.fetch_add(1, Ordering::SeqCst);
                                if attempt == 0 {
                                    (
                                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                        Json(json!({"error": "not ready"})),
                                    )
                                } else if attempt == 2 {
                                    (
                                        axum::http::StatusCode::CONFLICT,
                                        Json(json!({"error": "epoch is stale"})),
                                    )
                                } else {
                                    (axum::http::StatusCode::NO_CONTENT, Json(json!({})))
                                }
                            }
                            "stop" if counted_stops.fetch_add(1, Ordering::SeqCst) == 0 => (
                                axum::http::StatusCode::TOO_MANY_REQUESTS,
                                Json(json!({"error": "at capacity"})),
                            ),
                            _ => (axum::http::StatusCode::NO_CONTENT, Json(json!({}))),
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        );
        let client = SupervisorClient::new(&config).unwrap();
        let computer = Id::new();

        client.start(computer, 3).await.unwrap();
        client.stop(computer, 3).await.unwrap();
        let conflict = client.start(computer, 3).await.unwrap_err();
        assert!(conflict.contains("409"), "{conflict}");
        assert!(conflict.contains("epoch is stale"), "{conflict}");
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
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

    #[tokio::test]
    async fn worker_snapshot_uses_the_runtime_hosted_workspace_root() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
        let computer = Id::new();
        server.state.write().unwrap().computers.insert(
            computer,
            serde_json::from_value(json!({
                "id": computer,
                "owner": Id::new(),
                "kind": "hosted",
                "online": false,
                "workspace": "/old/snapshot/workspace",
                "name": "Old Desktop",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );
        let workspace = std::path::PathBuf::from(format!("workspaces/{computer}"));
        server
            .runtime
            .lock()
            .unwrap()
            .insert_hosted_workspace(computer, workspace.clone());

        let (computers, _) = snapshot(&server);

        assert_eq!(
            computers,
            vec![(computer, workspace.to_string_lossy().into_owned())]
        );
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }
}
