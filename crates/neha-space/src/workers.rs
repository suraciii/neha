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

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use neha::cluster::{CreateWorkerRequest, ResetAcceptedResponse, ResetState, ResetStatusResponse};
use neha::id::Id;

use crate::server::SpaceServer;
use crate::state::SharedRuntime;
use neha::diagnostics::scrub_error;

use crate::computer_link::ComputerLinks;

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
#[doc(hidden)]
pub fn workers_disabled_from_env() -> bool {
    std::env::var("NEHA_WORKERS_DISABLED")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

/// The environment settings of a worker-backed Hosted Space.
#[derive(Clone)]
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
    /// How often a billed Worker session settles and re-reads the policy.
    compute_settle: Duration,
    /// How long a draining Worker may keep serving in-flight requests.
    compute_drain_grace: Duration,
    /// How often an idle pass re-reads the clock and retries a failed stop.
    reconcile_interval: Duration,
    /// Bounded connect-refusal retry policy across a Supervisor `Recreate` window.
    connect_retry: ConnectRetryPolicy,
}

impl std::fmt::Debug for WorkerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerConfig")
            .field("supervisor_url", &self.supervisor_url)
            .field("supervisor_token", &"<redacted>")
            .field("space_id", &self.space_id)
            .field("public_host", &self.public_host)
            .field("image", &self.image)
            .field("reset_lost_window", &self.reset_lost_window)
            .field("always_on", &self.always_on)
            .field("idle", &self.idle)
            .field("desktops_per_user", &self.desktops_per_user)
            .field("desktops_per_space", &self.desktops_per_space)
            .field("compute_settle", &self.compute_settle)
            .field("compute_drain_grace", &self.compute_drain_grace)
            .field("reconcile_interval", &self.reconcile_interval)
            .field("connect_retry", &self.connect_retry)
            .finish()
    }
}

/// Bounded retry policy for Supervisor TCP connect refusals across a
/// `Recreate` restart window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConnectRetryPolicy {
    base: Duration,
    max_delay: Duration,
    budget: Duration,
}

impl ConnectRetryPolicy {
    const fn production() -> Self {
        Self {
            base: CONNECT_RETRY_BASE,
            max_delay: CONNECT_RETRY_MAX,
            budget: CONNECT_RETRY_BUDGET,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    const fn for_test() -> Self {
        Self {
            base: TEST_CONNECT_RETRY_BASE,
            max_delay: TEST_CONNECT_RETRY_MAX,
            budget: TEST_CONNECT_RETRY_BUDGET,
        }
    }
}

/// How long a draining Worker may finish an Action before it is stopped.
///
/// The grace keeps one in-flight Action's result, and the Run that waits on
/// it, from being lost when the credit or the policy runs out mid-action.
const COMPUTE_DRAIN_GRACE: Duration = Duration::from_secs(60);

/// How long a manual Wake holds a Desktop awake without work.
///
/// Ten minutes covers a User who is reading the screen or about to connect;
/// the idle timer then takes over again.
const WAKE_HOLD: Duration = Duration::from_secs(10 * 60);

/// Total attempts for a mutating Supervisor request, including the first.
const SUPERVISOR_ATTEMPTS: usize = 4;
const SUPERVISOR_RETRY_BASE: Duration = Duration::from_millis(25);
const SUPERVISOR_RETRY_MAX: Duration = Duration::from_millis(250);
/// Backoff parameters for Supervisor TCP connect refusals across a `Recreate`
/// restart window: 100ms, 200ms, 400ms, 800ms, 1.6s, then 2s steps up to 12s.
const CONNECT_RETRY_BASE: Duration = Duration::from_millis(100);
const CONNECT_RETRY_MAX: Duration = Duration::from_secs(2);
const CONNECT_RETRY_BUDGET: Duration = Duration::from_secs(12);
#[cfg(any(test, feature = "test-support"))]
const TEST_CONNECT_RETRY_BASE: Duration = Duration::from_millis(10);
#[cfg(any(test, feature = "test-support"))]
const TEST_CONNECT_RETRY_MAX: Duration = Duration::from_millis(40);
#[cfg(any(test, feature = "test-support"))]
const TEST_CONNECT_RETRY_BUDGET: Duration = Duration::from_millis(150);
/// The wait the Local Supervisor's pull contract defaults to when its
/// `Retry-After` header is unusable.
const DEFAULT_IMAGE_PULL_RETRY: Duration = Duration::from_secs(2);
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

/// How long the manager waits with no event before it reconciles idle state.
///
/// Demand and Computer channel changes wake it sooner; this is the floor that
/// still retries a failed idle stop and re-reads the clock without an event.
const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);

/// The least time between `start` retries for a running Worker whose channel
/// is not up yet.
///
/// A Worker connects a fraction of a second after its container starts, so a
/// per-tick retry would spam the Supervisor during that window; two seconds
/// still heals a container that died outside this manager.
const START_RETRY_BACKOFF: Duration = Duration::from_secs(2);

/// The longest the Supervisor's pull `Retry-After` may hold off a create.
///
/// The header crosses a proxy and the Supervisor before it reaches this
/// process, so a broken or hostile value must not freeze one Computer's
/// Desktop for minutes between manager passes.
const IMAGE_PULL_RETRY_MAX: Duration = Duration::from_secs(30);

/// Maximum interval backoff between background manager retries after repeated
/// Supervisor failures for the same Computer.
const ERROR_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Minimum interval before repeating the same `worker.fail` warning for a
/// Computer that remains in an error state.
const WARN_REPEAT_INTERVAL: Duration = Duration::from_secs(5 * 60);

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
        Some(Self::from_supervisor_url_lookup(supervisor_url, |name| {
            std::env::var_os(name)
        }))
    }

    /// Builds a [`WorkerConfig`] for an already-validated Supervisor base URL
    /// using a caller-supplied environment lookup.
    pub(crate) fn from_supervisor_url_lookup(
        supervisor_url: String,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Self {
        let env_str = |lookup: &mut dyn FnMut(&str) -> Option<std::ffi::OsString>, name: &str| {
            lookup(name).and_then(|value| value.into_string().ok())
        };
        let supervisor_token =
            env_str(&mut lookup, "NEHA_WORKER_SUPERVISOR_TOKEN").unwrap_or_default();
        let always_on = env_str(&mut lookup, "NEHA_WORKER_ALWAYS_ON")
            .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes"));
        let idle = env_str(&mut lookup, "NEHA_WORKER_IDLE_SECONDS")
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(600));
        let desktops_per_user = env_str(&mut lookup, "NEHA_DESKTOPS_PER_USER")
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(3);
        let desktops_per_space = env_str(&mut lookup, "NEHA_DESKTOPS_PER_SPACE")
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(10);
        let image = env_str(&mut lookup, "NEHA_WORKER_IMAGE")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        Self {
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
            compute_settle: crate::compute_meter::DEFAULT_SETTLE_INTERVAL,
            compute_drain_grace: COMPUTE_DRAIN_GRACE,
            reconcile_interval: RECONCILE_INTERVAL,
            connect_retry: ConnectRetryPolicy::production(),
        }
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
            compute_settle: crate::compute_meter::DEFAULT_SETTLE_INTERVAL,
            compute_drain_grace: COMPUTE_DRAIN_GRACE,
            reconcile_interval: RECONCILE_INTERVAL,
            connect_retry: ConnectRetryPolicy::for_test(),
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

    /// Sets how often an idle pass re-reads the clock for one test Space.
    ///
    /// Production keeps the one-second floor. A test that only needs the
    /// manager's first decision does not have to pay it.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_reconcile_interval(mut self, interval: Duration) -> Self {
        self.reconcile_interval = interval;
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

    /// Sets the connect-refusal retry policy so tests can exercise restart
    /// recovery in milliseconds without sleeping for the production window.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_connect_retry(
        mut self,
        base: Duration,
        max_delay: Duration,
        budget: Duration,
    ) -> Self {
        self.connect_retry = ConnectRetryPolicy {
            base,
            max_delay,
            budget,
        };
        self
    }

    /// Sets how many Desktops each User and the whole Space may hold.
    #[must_use]
    pub fn with_desktop_limits(mut self, per_user: u32, per_space: u32) -> Self {
        self.desktops_per_user = per_user;
        self.desktops_per_space = per_space;
        self
    }

    /// Sets how often a billed Worker session settles Hosted Compute usage.
    #[must_use]
    pub fn with_compute_settle(mut self, settle: Duration) -> Self {
        self.compute_settle = settle;
        self
    }

    /// Sets how long a draining Worker may finish an in-flight Action.
    #[must_use]
    pub fn with_compute_drain_grace(mut self, grace: Duration) -> Self {
        self.compute_drain_grace = grace;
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

    /// How often a billed Worker session settles Hosted Compute usage.
    #[must_use]
    pub fn compute_settle(&self) -> Duration {
        self.compute_settle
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
    connect_retry: ConnectRetryPolicy,
}

/// Transport error produced before any HTTP status arrives from the Supervisor.
enum TransportError {
    /// The request builder could not be cloned for retries.
    NotCloneable,
    /// The HTTP client returned a transport error.
    Http(reqwest::Error),
}

/// Test-only hook forcing one `ComputerReset` command settlement to fail so
/// tests can verify settle-before-release and recovery settlement.
#[cfg(any(test, feature = "test-support"))]
static FAIL_RESET_SETTLES: std::sync::LazyLock<Mutex<HashSet<Id>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

/// Fails the next foreground `settle_command` for `command` once, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_reset_settle_for_test(command: Id) {
    FAIL_RESET_SETTLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(command);
}

/// Consumes a one-shot settle-failure injection for `command`, if armed.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_fail_reset_settle_for_test(command: Id) -> bool {
    FAIL_RESET_SETTLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&command)
}

/// What one Worker create did with the image.
#[derive(Clone, Debug, Eq, PartialEq)]
enum CreateOutcome {
    /// The Supervisor created or reused the Worker's container.
    Created,
    /// The Supervisor is still pulling the Worker image in the background.
    ImagePulling {
        /// How long the Supervisor asked the Space to wait before asking
        /// again.
        retry_after: Duration,
    },
    /// The Supervisor recorded an image pull failure and reported it.
    PullFailed(String),
}

/// Why one Supervisor `start` request failed.
#[derive(Clone, Debug, Eq, PartialEq)]
enum StartError {
    /// The container no longer exists (`404 Not Found`), so the manager can
    /// self-heal by recreating and starting it once before reporting failure.
    MissingContainer(String),
    /// Every other Supervisor error.
    Failed(String),
}

impl StartError {
    fn message(&self) -> &str {
        match self {
            Self::MissingContainer(message) | Self::Failed(message) => message,
        }
    }

    fn into_message(self) -> String {
        match self {
            Self::MissingContainer(message) | Self::Failed(message) => message,
        }
    }
}

/// One Supervisor answer, classified before the Space retries anything.
enum SupervisorReply {
    /// The ordinary answer; the caller reads its status and body.
    Response(reqwest::Response),
    /// The Worker image is still downloading. Retrying inside this request
    /// only repeats the wait, so the Space treats it as progress.
    ImagePulling {
        /// The `Retry-After` the Supervisor published, when it did.
        retry_after: Duration,
    },
}

impl SupervisorReply {
    /// Returns the response, or the failure a non-create caller reports.
    ///
    /// Only a create can normally observe `image_pulling`; a start, stop,
    /// delete, or status read that sees it is a Supervisor failure like any
    /// other transient status.
    fn response(self, operation: &str) -> Result<reqwest::Response, String> {
        match self {
            Self::Response(response) => Ok(response),
            Self::ImagePulling { .. } => Err(format!(
                "the Supervisor {operation} request answered 503: the Worker image is being pulled"
            )),
        }
    }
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
    /// The command whose answer this reset still owes.
    ///
    /// When recovery confirms the Supervisor completed, it settles this
    /// command's row with `result` before releasing the Computer, so a same-id
    /// retry replays the recorded answer instead of clearing the Workspace
    /// again after Runs resumed.
    command: Id,
    /// The result the original command records once the reset is confirmed.
    result: serde_json::Value,
    before: u64,
    target: Option<u64>,
    started: tokio::time::Instant,
    unreadable_since: Option<tokio::time::Instant>,
    none_since: Option<tokio::time::Instant>,
    saw_running: bool,
    foreground: bool,
    /// Set once the Supervisor has confirmed this reset complete, so a retry
    /// of a failed `settle_command` still settles the row even if the
    /// Supervisor later restarts and loses its in-memory reset status.
    confirmed_complete: bool,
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
            connect_retry: config.connect_retry,
        })
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    fn http_for_test(&self) -> &Arc<reqwest::Client> {
        &self.client
    }

    async fn create(
        &self,
        computer: Id,
        workspace: &str,
        token: &str,
        epoch: u64,
    ) -> Result<CreateOutcome, String> {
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
        match response {
            SupervisorReply::ImagePulling { retry_after } => {
                Ok(CreateOutcome::ImagePulling { retry_after })
            }
            SupervisorReply::Response(response) => {
                if response.status().is_success() {
                    Ok(CreateOutcome::Created)
                } else {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    // A Local Supervisor turns its recorded pull failure into
                    // a coded 502; every other non-success create stays an
                    // ordinary error the manager only warns about.
                    if supervisor_body_code(&body).as_deref() == Some("image_pull_failed") {
                        let detail = supervisor_body_error(&body).unwrap_or_else(|| {
                            format!("the Supervisor create request answered {status}")
                        });
                        return Ok(CreateOutcome::PullFailed(scrub_error(&detail)));
                    }
                    Err(supervisor_status_failure("create", status, &body))
                }
            }
        }
    }

    async fn start(&self, computer: Id, epoch: u64) -> Result<(), StartError> {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/start", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self
            .send("start", request)
            .await
            .map_err(StartError::Failed)?
            .response("start")
            .map_err(StartError::Failed)?;
        if response.status().is_success() {
            Ok(())
        } else if response.status() == reqwest::StatusCode::NOT_FOUND {
            Err(StartError::MissingContainer(
                supervisor_response_failure("start", response).await,
            ))
        } else {
            Err(StartError::Failed(
                supervisor_response_failure("start", response).await,
            ))
        }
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
        let response = self.send("delete", request).await?.response("delete")?;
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
        let response = match self.send("read reset", request).await {
            Ok(SupervisorReply::Response(response)) => response,
            Ok(SupervisorReply::ImagePulling { .. }) | Err(_) => {
                return Err(ResetStatusError::Unavailable);
            }
        };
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
        let connect_deadline = tokio::time::Instant::now() + self.connect_retry.budget;
        let mut maybe_accepted = false;
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let response = match self
                .send_retrying_connect("reset", &request, connect_deadline)
                .await
            {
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
            command: Id::new(),
            result: serde_json::json!({}),
            before,
            target: None,
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: true,
            confirmed_complete: false,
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
        let response = self.send(action, request).await?.response(action)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure(action, response).await)
        }
    }

    /// Sends one request, retrying TCP connect refusals up to
    /// `connect_deadline`.
    ///
    /// A connect refusal guarantees no bytes reached the Supervisor, so
    /// retrying survives a Supervisor `Recreate` restart window cleanly and is
    /// safe even for non-idempotent POSTs such as `/reset`.
    async fn send_retrying_connect(
        &self,
        operation: &str,
        request: &reqwest::RequestBuilder,
        connect_deadline: tokio::time::Instant,
    ) -> Result<reqwest::Response, TransportError> {
        let mut delay = self.connect_retry.base;
        let mut attempt: usize = 0;
        loop {
            attempt += 1;
            let Some(cloned) = request.try_clone() else {
                return Err(TransportError::NotCloneable);
            };
            match cloned.send().await {
                Ok(response) => return Ok(response),
                Err(error) if error.is_connect() => {
                    let remaining =
                        connect_deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(TransportError::Http(error));
                    }
                    tracing::debug!(
                        operation,
                        attempt,
                        "the Supervisor connection was refused; retrying"
                    );
                    tokio::time::sleep(delay.min(remaining)).await;
                    delay = delay.saturating_mul(2).min(self.connect_retry.max_delay);
                }
                Err(error) => return Err(TransportError::Http(error)),
            }
        }
    }

    /// Sends one request, retrying only the Supervisor's bounded transient
    /// failures. A 409 or 400 is final; the caller needs its status and body
    /// to act on it.
    ///
    /// A `503` whose body names `image_pulling` is a wait, not a failure: the
    /// pull of the 1.83 GB Worker image takes minutes, so retrying four times
    /// inside one request only burns the caller's pass. It returns after the
    /// first attempt and the manager asks again on its next interval.
    ///
    /// A refused connection is a transient failure too: recreating the
    /// Supervisor process leaves a multi-second window with no endpoint, so
    /// connect refusals use their own capped exponential backoff budget
    /// separate from the short HTTP `503`/`429` retry loop.
    async fn send(
        &self,
        operation: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<SupervisorReply, String> {
        let connect_deadline = tokio::time::Instant::now() + self.connect_retry.budget;
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let response = match self
                .send_retrying_connect(operation, &request, connect_deadline)
                .await
            {
                Ok(response) => response,
                Err(TransportError::NotCloneable) => {
                    return Err("the Supervisor request cannot be retried".to_owned());
                }
                Err(TransportError::Http(error)) => {
                    return Err(supervisor_failure(operation, &error));
                }
            };
            let status = response.status();
            if !matches!(
                status,
                reqwest::StatusCode::SERVICE_UNAVAILABLE | reqwest::StatusCode::TOO_MANY_REQUESTS
            ) {
                return Ok(SupervisorReply::Response(response));
            }
            // Both transient statuses carry a bounded, small body. Reading it
            // is what lets a 503 tell the image pull apart from a request
            // budget timeout, and the final attempt already needs the text for
            // its error.
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs);
            let body = response.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && supervisor_body_code(&body).as_deref() == Some("image_pulling")
            {
                return Ok(SupervisorReply::ImagePulling {
                    retry_after: retry_after
                        .unwrap_or(DEFAULT_IMAGE_PULL_RETRY)
                        .min(IMAGE_PULL_RETRY_MAX),
                });
            }
            if attempt == SUPERVISOR_ATTEMPTS {
                return Err(supervisor_status_failure(operation, status, &body));
            }
            let mut wait = delay;
            if let Some(retry_after) = retry_after {
                wait = wait.max(retry_after.min(Duration::from_secs(5)));
            }
            tokio::time::sleep(wait).await;
            delay = (delay * 2).min(SUPERVISOR_RETRY_MAX);
        }
        unreachable!("the retry loop returns on its final attempt")
    }
}

/// Stops and removes every worker that belongs to one Space.
#[doc(hidden)]
pub async fn stop_space_workers(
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
    let response = client
        .send("delete Space workers", response)
        .await?
        .response("delete Space workers")?;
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

/// Why one Computer is draining its Worker, and when it must stop.
#[derive(Clone, Debug)]
struct DrainState {
    /// The Hosted Compute refusal relayed to Runs and clients.
    reason: String,
    /// The stable machine code naming that refusal.
    code: DrainCode,
    /// Monotonic per-Computer generation. Every mark bumps it, even when the
    /// reason and code are unchanged, so a conditional clear can tell a new
    /// refusal from the mark it captured before admission.
    generation: u64,
    /// When the drain stops waiting for in-flight Actions.
    deadline: Option<Instant>,
}

/// The stable machine code naming why Hosted Compute refused a Computer.
///
/// A viewer reports it next to the privacy-safe reason, so a client can react
/// to the cause without parsing prose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrainCode {
    /// The Operator paused Hosted Computers deployment-wide.
    ComputePaused,
    /// The Space's Deployment credit is exhausted or its hosted access is
    /// suspended by the Operator.
    CreditSuspended,
    /// The Computer owner reached their monthly Space spending limit.
    #[default]
    QuotaExceeded,
    /// The policy or spend store could not be read (fail-closed).
    Unavailable,
}

impl DrainCode {
    /// The code a viewer sends to its client.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ComputePaused => "compute_paused",
            Self::CreditSuspended => "credit_suspended",
            Self::QuotaExceeded => "quota_exceeded",
            Self::Unavailable => "unavailable",
        }
    }

    /// The code naming one Hosted Compute refusal.
    #[must_use]
    pub fn for_refusal(refusal: &crate::billing::ComputeRefusal) -> Self {
        use crate::billing::ComputeRefusal;

        match refusal {
            ComputeRefusal::Paused => Self::ComputePaused,
            ComputeRefusal::SpaceCreditExhausted { .. } | ComputeRefusal::SpaceSuspended => {
                Self::CreditSuspended
            }
            ComputeRefusal::OwnerLimitExceeded { .. } => Self::QuotaExceeded,
            ComputeRefusal::StoreUnavailable => Self::Unavailable,
        }
    }
}

/// Why one Hosted Computer is draining, as a client sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainView {
    /// The privacy-safe reason relayed to viewers and queued Runs.
    pub reason: String,
    /// The stable machine code naming the refusal.
    pub code: DrainCode,
}

/// The running Computers one billing event must re-check.
#[derive(Default)]
pub(crate) struct BillingRecheck {
    /// Re-check every Computer because the shared Space credit changed.
    pub(crate) all: bool,
    /// Re-check only these owners' Computers because their monthly limit
    /// changed.
    pub(crate) owners: std::collections::HashSet<Id>,
}

/// The one worker runtime a Space uses: the Supervisor client, each Desktop's
/// phase, and the manual holds that keep a Desktop awake without work.
/// Run demand per Computer: `computer -> { run -> (acting User, holders) }`.
type RunDemands = Mutex<HashMap<Id, HashMap<Id, (Id, usize)>>>;

pub struct WorkerRuntime {
    config: WorkerConfig,
    client: SupervisorClient,
    epoch: AtomicU64,
    resets: Mutex<HashMap<Id, ResetTracking>>,
    phases: Mutex<HashMap<Id, WorkerPhase>>,
    held_until: Mutex<HashMap<Id, Instant>>,
    /// Computers whose Worker image the Supervisor is pulling.
    pulling: Mutex<HashSet<Id>>,
    /// The create failure that ended each Computer's image pull, so a waiting
    /// viewer can fail fast instead of waiting out the long pull budget. The
    /// observation time scopes the failure to the watch that saw it.
    pull_failure: Mutex<HashMap<Id, PullFailure>>,
    /// The latest Supervisor create, ensure, or start failure for each
    /// Computer, tagged with a monotonic generation so a waiting Hosted
    /// Computer bind can tell a fresh failure from one recorded before it
    /// acquired demand.
    start_failure: Mutex<HashMap<Id, StartFailure>>,
    /// Monotonic generation counter for [`Self::start_failure`], never reset
    /// on removal so clear-and-re-fail never collides with a prior generation.
    start_failure_generation: AtomicU64,
    /// When the Supervisor asked this Computer's next create to wait until.
    create_after: Mutex<HashMap<Id, Instant>>,
    /// Bumped on every image-pull state transition, so waiting viewers wake
    /// instead of polling the state.
    pull_changes: tokio::sync::watch::Sender<u64>,
    /// Bumped whenever a Computer's start failure is recorded or cleared, so
    /// waiting Hosted Computer binds wake immediately.
    start_failure_changes: tokio::sync::watch::Sender<u64>,
    /// Computers whose Worker stopped and must be compared with the current
    /// image and resources before it starts again.
    reconcile: Mutex<HashSet<Id>>,
    /// Wakes the manager as soon as demand appears instead of waiting out its
    /// idle reconcile interval.
    demand: tokio::sync::Notify,
    /// Computers whose error backoff should be cleared on the next manager
    /// pass because new explicit demand (Wake or Run demand) arrived.
    backoff_resets: Mutex<HashSet<Id>>,
    /// Set by Space-wide `notify_demand()` calls so explicit Space-level
    /// triggers clear error backoff; releasing demand (`RunDemandGuard::drop`)
    /// deliberately leaves this false.
    backoff_reset_all: AtomicBool,
    /// Set when another resource spent the shared credit or limit, so the
    /// manager re-checks every running Computer before its next slice.
    billing_recheck_all: AtomicBool,
    /// Active Run demand per Computer: `computer -> { run -> (acting, holders) }`.
    ///
    /// A Run acquires one guard when it first needs a Worker-backed Computer
    /// and releases it when that turn ends. A short-lived auxiliary runtime
    /// (a transfer target) may hold a second guard for the same pair, so the
    /// count keeps the demand until the last holder drops it. This is the only
    /// evidence that a Worker must stay up for Run work; a queued, waiting, or
    /// purely textual Run does not appear here.
    run_demands: RunDemands,
    /// Owners whose monthly limit a Space Model call may have reached, so the
    /// manager re-checks only their running Computers.
    billing_recheck_owners: Mutex<HashSet<Id>>,
    /// Computers whose Hosted Compute eligibility was revoked: they take no
    /// new Worker and stop the running one after its in-flight Action.
    draining: Mutex<HashMap<Id, DrainState>>,
    /// Monotonic drain generation across clears and re-marks. A per-Computer
    /// counter reset on removal would repeat a generation after an ABA.
    drain_generation: std::sync::atomic::AtomicU64,
    /// Bumped on every drain-state transition, so a viewer waiting for a
    /// sleeping Computer ends at once instead of waiting out the attach limit.
    drain_changes: tokio::sync::watch::Sender<u64>,
    /// The Space's channel table, so a drain-state change invalidates live
    /// client views of a Computer. Absent in a runtime built without a server.
    links: Mutex<Option<Weak<ComputerLinks>>>,
    /// One async lock per Computer, held across the whole Supervisor
    /// lifecycle operation the manager or a command drives, so the two never
    /// interleave create, start, stop, delete, or reset for one Computer.
    lifecycle: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
}

/// One recorded pull failure and when this Space observed it.
struct PullFailure {
    message: String,
    at: Instant,
}

/// One recorded Supervisor start failure and its monotonic generation.
struct StartFailure {
    message: String,
    generation: u64,
}

/// Keeps one Run's demand for one Computer until the turn ends.
///
/// The guard is held by the runtime that first needed the Computer, so a
/// multi-step turn keeps its Worker up between actions. Dropping it (the Run
/// ended, failed, was cancelled, or entered `Waiting`) releases the demand and
/// lets the normal idle window stop the Worker.
pub(crate) struct RunDemandGuard {
    runtime: Arc<WorkerRuntime>,
    computer: Id,
    run: Id,
}

impl Drop for RunDemandGuard {
    fn drop(&mut self) {
        let empty = if let Ok(mut demands) = self.runtime.run_demands.lock() {
            let empty = match demands.get_mut(&self.computer) {
                Some(runs) => {
                    if let Some((_, holders)) = runs.get_mut(&self.run) {
                        *holders = holders.saturating_sub(1);
                        if *holders == 0 {
                            runs.remove(&self.run);
                        }
                    }
                    runs.is_empty()
                }
                None => true,
            };
            if empty {
                demands.remove(&self.computer);
            }
            empty
        } else {
            false
        };
        if empty {
            // The manager re-reads demand before it stops; waking it lets the
            // idle transition happen promptly without resetting error backoff.
            self.runtime.notify_demand_released();
        }
    }
}

/// Holds a confirmed Worker reset's tracking entry until the caller settles
/// its command row in the record.
///
/// Dropping the lease without calling [`Self::complete`] (on a failed
/// `settle_command` or a cancelled command task) hands the confirmed entry to
/// background recovery and wakes the manager so `reconcile_reset` retries
/// settlement and releases the Computer only once the row is durable.
pub struct WorkerResetLease<'a> {
    runtime: &'a WorkerRuntime,
    computer: Id,
    op_id: Id,
    completed: bool,
}

impl std::fmt::Debug for WorkerResetLease<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkerResetLease")
            .field("computer", &self.computer)
            .field("op_id", &self.op_id)
            .field("completed", &self.completed)
            .finish()
    }
}

impl WorkerResetLease<'_> {
    /// Forgets the reset tracking after the command row has been durably settled.
    pub fn complete(mut self) {
        self.completed = true;
        self.runtime.forget_reset(self.computer, self.op_id);
    }

    /// Hands the confirmed reset to background recovery and wakes the manager.
    pub fn handoff(mut self) {
        self.completed = true;
        self.runtime.handoff_reset(self.op_id);
        self.runtime.notify_demand();
    }
}

impl Drop for WorkerResetLease<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.runtime.handoff_reset(self.op_id);
            self.runtime.notify_demand();
        }
    }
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
        let runtime = Arc::new(Self {
            config,
            client,
            epoch: AtomicU64::new(0),
            resets: Mutex::new(HashMap::new()),
            phases: Mutex::new(HashMap::new()),
            held_until: Mutex::new(HashMap::new()),
            pulling: Mutex::new(HashSet::new()),
            pull_failure: Mutex::new(HashMap::new()),
            start_failure: Mutex::new(HashMap::new()),
            start_failure_generation: AtomicU64::new(0),
            create_after: Mutex::new(HashMap::new()),
            pull_changes: tokio::sync::watch::channel(0).0,
            start_failure_changes: tokio::sync::watch::channel(0).0,
            reconcile: Mutex::new(HashSet::new()),
            demand: tokio::sync::Notify::new(),
            backoff_resets: Mutex::new(HashSet::new()),
            backoff_reset_all: AtomicBool::new(false),
            billing_recheck_all: AtomicBool::new(false),
            run_demands: Mutex::new(HashMap::new()),
            billing_recheck_owners: Mutex::new(HashSet::new()),
            draining: Mutex::new(HashMap::new()),
            drain_generation: std::sync::atomic::AtomicU64::new(0),
            drain_changes: tokio::sync::watch::channel(0).0,
            links: Mutex::new(None),
            lifecycle: Mutex::new(HashMap::new()),
        });
        Ok(runtime)
    }

    /// Tells the manager that a Hosted Computer has new demand.
    ///
    /// A permit is kept while the manager is busy, so a notification that
    /// arrives before the manager waits is not lost.
    pub fn notify_demand(&self) {
        self.backoff_reset_all.store(true, Ordering::SeqCst);
        self.demand.notify_one();
    }

    /// Wakes the manager for one Computer's explicit demand, resetting error
    /// backoff for that Computer only.
    fn notify_demand_for(&self, computer: Id) {
        if let Ok(mut resets) = self.backoff_resets.lock() {
            resets.insert(computer);
        }
        self.demand.notify_one();
    }

    /// Wakes the manager after Run demand was released without clearing error
    /// backoff.
    fn notify_demand_released(&self) {
        self.demand.notify_one();
    }

    /// Consumes pending error-backoff resets since the last manager wake.
    fn take_backoff_resets(&self) -> (bool, HashSet<Id>) {
        let all = self.backoff_reset_all.swap(false, Ordering::SeqCst);
        let computers = self
            .backoff_resets
            .lock()
            .map(|mut resets| std::mem::take(&mut *resets))
            .unwrap_or_default();
        (all, computers)
    }

    /// Records one Run's demand for a Computer and wakes the manager.
    ///
    /// The caller holds the returned guard for the whole turn. The table is
    /// only locked for the insert; the notification happens after the lock is
    /// released, so no lock is held across a wake or an await.
    pub(crate) fn acquire_run_demand(
        self: &Arc<Self>,
        computer: Id,
        run: Id,
        acting: Id,
    ) -> RunDemandGuard {
        if let Ok(mut demands) = self.run_demands.lock() {
            let runs = demands.entry(computer).or_default();
            match runs.get_mut(&run) {
                Some((known, holders)) => {
                    *known = acting;
                    *holders += 1;
                }
                None => {
                    runs.insert(run, (acting, 1));
                }
            }
        }
        if !self.is_draining(computer) && !self.links_online(computer) {
            // Mark an asleep Computer Starting immediately so subscribed clients
            // show live wake progress before the lifecycle tick acquires its
            // lock. Keep any prior failure map entry intact here so a fresh
            // pull/start failure observed during concurrent admission is never
            // erased; `viewed_computer` hides `start_failed` while `starting`
            // is true, and a successful create/start/connect clears failures.
            let transitioned = self
                .phases
                .lock()
                .map(|mut phases| {
                    if phases
                        .get(&computer)
                        .copied()
                        .unwrap_or(WorkerPhase::Asleep)
                        == WorkerPhase::Asleep
                    {
                        phases.insert(computer, WorkerPhase::Starting);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if transitioned {
                self.notify_link_change(computer);
            }
        }
        self.notify_demand_for(computer);
        RunDemandGuard {
            runtime: Arc::clone(self),
            computer,
            run,
        }
    }

    /// Whether any Run currently needs this Computer.
    #[must_use]
    pub(crate) fn has_run_demand(&self, computer: Id) -> bool {
        self.run_demands
            .lock()
            .map(|demands| demands.get(&computer).is_some_and(|runs| !runs.is_empty()))
            .unwrap_or(false)
    }

    /// The User whose Run first asked for this Computer, in a stable order.
    ///
    /// The manager uses it for Hosted Compute admission. The smallest Run id
    /// makes the choice deterministic when several Runs wait together.
    #[must_use]
    pub(crate) fn demand_acting(&self, computer: Id) -> Option<Id> {
        self.run_demands.lock().ok().and_then(|demands| {
            demands.get(&computer).and_then(|runs| {
                runs.iter()
                    .min_by_key(|(run, _)| **run)
                    .map(|(_, (acting, _))| *acting)
            })
        })
    }

    /// Points the runtime at the Space's channel table after the server is
    /// built, so a drain-state change reaches subscribed clients.
    pub(crate) fn set_link_table(&self, links: Weak<ComputerLinks>) {
        if let Ok(mut table) = self.links.lock() {
            *table = Some(links);
        }
    }

    /// Returns a receiver that ticks on every drain-state transition.
    pub(crate) fn drain_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.drain_changes.subscribe()
    }

    /// Wakes viewers waiting for a Computer to come up.
    fn notify_drain_change(&self) {
        self.drain_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Invalidates the live views of one Computer after its phase, failure, or
    /// drain state moved.
    fn notify_link_change(&self, computer: Id) {
        let links = self
            .links
            .lock()
            .ok()
            .and_then(|links| links.as_ref().and_then(Weak::upgrade));
        if let Some(links) = links {
            links.notify_change(computer);
        }
    }

    /// Whether this Computer currently has an online channel in the link table.
    fn links_online(&self, computer: Id) -> bool {
        self.links
            .lock()
            .ok()
            .and_then(|links| links.as_ref().and_then(Weak::upgrade))
            .is_some_and(|links| links.online(computer))
    }

    /// Wakes the manager to re-check every running Computer's eligibility
    /// after a Model debit or another billing event spent the shared limit.
    pub fn notify_billing_change(&self) {
        self.billing_recheck_all.store(true, Ordering::SeqCst);
        self.notify_demand();
    }

    /// Wakes the manager to re-check one owner's running Computers after a
    /// Space Model call spent part of that owner's monthly limit.
    pub fn notify_owner_billing_change(&self, owner: Id) {
        self.billing_recheck_owners
            .lock()
            .map(|mut owners| owners.insert(owner))
            .ok();
        self.notify_demand();
    }

    /// Takes the pending billing re-check targets.
    pub(crate) fn take_billing_recheck(&self) -> BillingRecheck {
        BillingRecheck {
            all: self.billing_recheck_all.swap(false, Ordering::SeqCst),
            owners: self
                .billing_recheck_owners
                .lock()
                .map(|mut owners| std::mem::take(&mut *owners))
                .unwrap_or_default(),
        }
    }

    /// The Computers currently draining their Workers.
    #[must_use]
    pub fn draining_computers(&self) -> Vec<Id> {
        self.draining
            .lock()
            .map(|draining| draining.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Waits for the next demand notification. Only the manager loop calls it.
    pub(crate) async fn wait_demand(&self) {
        self.demand.notified().await;
    }

    /// Acquires the lifecycle lock for one Computer.
    ///
    /// The manager holds it for a whole reconcile task; a command that drives
    /// the same Computer's Supervisor lifecycle waits for that operation
    /// instead of racing it. The lock lives in the runtime, not on the method
    /// that talks to the Supervisor, so the manager can take it once and call
    /// several operations under it.
    pub(crate) async fn lock_lifecycle(&self, computer: Id) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut lifecycle = self
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(lifecycle.entry(computer).or_default())
        };
        lock.lock_owned().await
    }

    /// Acquires the lifecycle lock for one Computer, for a test that observes
    /// the ordering between a manager operation and a command.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn lock_lifecycle_for_test(&self, computer: Id) -> tokio::sync::OwnedMutexGuard<()> {
        self.lock_lifecycle(computer).await
    }

    /// Returns whether a pull failure is currently cached for one Computer.
    ///
    /// Tests use this to observe a recorded failure without taking the
    /// lifecycle lock, which a held retry attempt may already own.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn has_pull_failure_for_test(&self, computer: Id) -> bool {
        self.pull_failure(computer).is_some()
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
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

    /// Records the phase the manager observed and notifies subscribed clients
    /// when the phase changed.
    pub fn set_phase(&self, computer: Id, phase: WorkerPhase) {
        let changed = self
            .phases
            .lock()
            .map(|mut phases| phases.insert(computer, phase) != Some(phase))
            .unwrap_or(false);
        if changed {
            self.notify_link_change(computer);
        }
    }

    /// Marks one Computer as draining because Hosted Compute no longer admits it.
    ///
    /// A caller that knows the refusal uses [`Self::mark_draining_with_code`];
    /// a free-text reason keeps the compatibility `quota_exceeded` code.
    ///
    /// The first mark starts the grace clock. A repeated refusal keeps that
    /// first deadline, so a policy that stays refusing can never extend a
    /// drain past its grace window.
    pub fn mark_draining(&self, computer: Id, reason: &str) {
        self.mark_draining_with_code(computer, reason, DrainCode::default());
    }

    /// Marks one Computer as draining with the stable code naming the refusal.
    pub fn mark_draining_with_code(&self, computer: Id, reason: &str, code: DrainCode) {
        let generation = self
            .drain_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .wrapping_add(1);
        let changed = {
            let Ok(mut draining) = self.draining.lock() else {
                return;
            };
            match draining.entry(computer) {
                Entry::Occupied(mut entry) => {
                    entry.get_mut().reason = reason.to_owned();
                    entry.get_mut().code = code;
                    entry.get_mut().generation = generation;
                    true
                }
                Entry::Vacant(entry) => {
                    entry.insert(DrainState {
                        reason: reason.to_owned(),
                        code,
                        generation,
                        deadline: Some(Instant::now() + self.config.compute_drain_grace),
                    });
                    true
                }
            }
        };
        if changed {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
    }

    /// Whether the Computer is draining its Worker.
    #[must_use]
    pub fn is_draining(&self, computer: Id) -> bool {
        self.draining
            .lock()
            .map(|draining| draining.contains_key(&computer))
            .unwrap_or(false)
    }
    /// The current drain generation of one Computer, if it is draining.
    #[must_use]
    pub fn drain_generation(&self, computer: Id) -> Option<u64> {
        self.draining
            .lock()
            .ok()
            .and_then(|draining| draining.get(&computer).map(|state| state.generation))
    }

    /// Clears one Computer's drain only if it still has `generation`.
    ///
    /// The comparison and removal happen under the same lock, so a refusal
    /// that lands after admission awaited is never erased by a stale clear.
    pub(crate) fn clear_draining_if_generation(&self, computer: Id, generation: u64) -> bool {
        let cleared = self.draining.lock().is_ok_and(|mut draining| {
            if draining
                .get(&computer)
                .is_some_and(|state| state.generation == generation)
            {
                draining.remove(&computer);
                true
            } else {
                false
            }
        });
        if cleared {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
        cleared
    }

    /// The refusal that placed the Computer in draining, when it is draining.
    #[must_use]
    pub fn draining_reason(&self, computer: Id) -> Option<String> {
        self.drain(computer).map(|drain| drain.reason)
    }

    /// Why the Computer is draining, when it is.
    #[must_use]
    pub fn drain(&self, computer: Id) -> Option<DrainView> {
        self.draining.lock().ok().and_then(|draining| {
            draining.get(&computer).map(|state| DrainView {
                reason: state.reason.clone(),
                code: state.code,
            })
        })
    }

    /// Ends the Computer's drain; it may start Workers again.
    pub fn clear_draining(&self, computer: Id) {
        let removed = self
            .draining
            .lock()
            .map(|mut draining| draining.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
    }

    /// When a draining Computer must stop even with an Action in flight.
    #[must_use]
    pub fn drain_deadline(&self, computer: Id) -> Option<Instant> {
        self.draining
            .lock()
            .ok()
            .and_then(|draining| draining.get(&computer).and_then(|state| state.deadline))
    }

    /// Sets a pull state for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_pulling_for_test(&self, computer: Id, pulling: bool) {
        if let Ok(mut set) = self.pulling.lock() {
            if pulling {
                set.insert(computer);
            } else {
                set.remove(&computer);
            }
        }
        self.notify_pull_change();
    }

    /// Records a pull failure for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_pull_failure_for_test(&self, computer: Id, message: &str) {
        if let Ok(mut failures) = self.pull_failure.lock() {
            failures.insert(
                computer,
                PullFailure {
                    message: message.to_owned(),
                    at: Instant::now(),
                },
            );
        }
        self.notify_pull_change();
    }

    /// Records a Supervisor start failure for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_start_failure_for_test(&self, computer: Id, message: &str) {
        self.record_start_failure(computer, message);
    }

    /// Whether the Supervisor is pulling this Computer's Worker image.
    #[must_use]
    pub(crate) fn pulling(&self, computer: Id) -> bool {
        self.pulling
            .lock()
            .map(|pulling| pulling.contains(&computer))
            .unwrap_or(false)
    }

    /// The create failure that ended this Computer's image pull, if one did.
    ///
    /// A waiting viewer ends its watch with this message instead of waiting
    /// out the pull budget: the image will not appear on its own. The returned
    /// time says when the failure was observed, so a watch can tell a fresh
    /// answer from a failure that predates it.
    #[must_use]
    pub(crate) fn pull_failure(&self, computer: Id) -> Option<(String, Instant)> {
        self.pull_failure.lock().ok().and_then(|failures| {
            failures
                .get(&computer)
                .map(|failure| (failure.message.clone(), failure.at))
        })
    }

    /// The generation of the latest recorded start failure for this Computer,
    /// if one is present.
    #[must_use]
    pub(crate) fn start_failure_generation(&self, computer: Id) -> Option<u64> {
        self.start_failure
            .lock()
            .ok()
            .and_then(|failures| failures.get(&computer).map(|failure| failure.generation))
    }

    /// Whether the most recent Worker start or image-pull attempt for this
    /// Computer failed.
    #[must_use]
    pub fn has_start_failure(&self, computer: Id) -> bool {
        let start = self
            .start_failure
            .lock()
            .map(|failures| failures.contains_key(&computer))
            .unwrap_or(false);
        start
            || self
                .pull_failure
                .lock()
                .map(|failures| failures.contains_key(&computer))
                .unwrap_or(false)
    }

    /// The latest Supervisor create, ensure, or start failure for this
    /// Computer and its monotonic generation, when one occurred.
    #[must_use]
    pub(crate) fn start_failure(&self, computer: Id) -> Option<(String, u64)> {
        self.start_failure.lock().ok().and_then(|failures| {
            failures
                .get(&computer)
                .map(|failure| (failure.message.clone(), failure.generation))
        })
    }

    /// Returns a receiver that ticks whenever a Computer's start failure is
    /// recorded or cleared.
    pub(crate) fn start_failure_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.start_failure_changes.subscribe()
    }

    /// Wakes every waiter observing start-failure transitions.
    fn notify_start_failure_change(&self) {
        self.start_failure_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records a scrubbed Supervisor create/ensure/start failure for one
    /// Computer and wakes waiting Hosted binds.
    fn record_start_failure(&self, computer: Id, failure: &str) {
        let generation = self
            .start_failure_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let newly_failed = self
            .start_failure
            .lock()
            .map(|mut failures| {
                failures
                    .insert(
                        computer,
                        StartFailure {
                            message: scrub_error(failure),
                            generation,
                        },
                    )
                    .is_none()
            })
            .unwrap_or(false);
        self.notify_start_failure_change();
        if newly_failed {
            self.notify_link_change(computer);
        }
    }

    /// Clears recorded start and image-pull failures without emitting a client
    /// view invalidation, so callers that also transition `phase` can coalesce
    /// both updates into one `ComputerChanged` notification.
    fn clear_wake_failures_quiet(&self, computer: Id) -> bool {
        let removed_start = self
            .start_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed_start {
            self.notify_start_failure_change();
        }
        let removed_pull = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed_pull {
            self.notify_pull_change();
        }
        removed_start || removed_pull
    }

    /// Clears recorded start and image-pull failures and notifies subscribed
    /// clients when either was present.
    fn clear_wake_failures(&self, computer: Id) {
        if self.clear_wake_failures_quiet(computer) {
            self.notify_link_change(computer);
        }
    }

    /// Clears a recorded start failure once a Worker starts, connects, or is
    /// removed.
    fn clear_start_failure(&self, computer: Id) {
        let removed = self
            .start_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_start_failure_change();
            self.notify_link_change(computer);
        }
    }

    /// When the Supervisor asked this Computer's next create to wait until.
    pub(crate) fn create_after(&self, computer: Id) -> Option<Instant> {
        self.create_after
            .lock()
            .ok()
            .and_then(|deadlines| deadlines.get(&computer).copied())
    }

    /// Returns a receiver that ticks on every pull-state transition.
    pub(crate) fn pull_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.pull_changes.subscribe()
    }

    /// Wakes every viewer waiting on a pull-state transition.
    fn notify_pull_change(&self) {
        self.pull_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records that the Supervisor is pulling the Worker image.
    ///
    /// The phase is left to the tick that saw this answer: it knows the live
    /// demand, so an idle Computer settles Asleep instead of flickering
    /// `Asleep -> Starting -> Asleep` on every pull-wait pass.
    fn image_pulling(&self, computer: Id, retry_after: Duration) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.insert(computer);
        }
        // A new pull answer from the Supervisor means any earlier failure was
        // superseded: the retry after the pull cooldown starts a new attempt.
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.insert(computer, Instant::now() + retry_after);
        }
        self.clear_start_failure(computer);
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Records that the Worker image is present and its create succeeded.
    fn image_pulled(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Records the Local Supervisor's pull failure and ends the wait.
    fn image_pull_failed(&self, computer: Id, failure: &str) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let newly_failed = self
            .pull_failure
            .lock()
            .map(|mut failures| {
                failures
                    .insert(
                        computer,
                        PullFailure {
                            message: failure.to_owned(),
                            at: Instant::now(),
                        },
                    )
                    .is_none()
            })
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if newly_failed {
            self.notify_link_change(computer);
        }
    }

    /// Clears a pull wait after any ordinary create failure.
    ///
    /// An ordinary error (a Cluster conflict, capacity, a timeout) says
    /// nothing about the image, so it must never make a waiting viewer report
    /// an image-pull failure.
    fn image_create_failed(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Forgets everything this Space knows about a Computer's image pull.
    fn forget_image_pull(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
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
    async fn create(
        &self,
        computer: Id,
        workspace: &str,
        token: &str,
    ) -> Result<CreateOutcome, String> {
        match self
            .client
            .create(computer, workspace, token, self.epoch())
            .await
        {
            Ok(CreateOutcome::Created) => {
                self.image_pulled(computer);
                Ok(CreateOutcome::Created)
            }
            Ok(CreateOutcome::ImagePulling { retry_after }) => {
                // The image download is progress, not a failure: keep the
                // Computer Starting and do not ask again before the
                // Supervisor's own retry deadline.
                self.image_pulling(computer, retry_after);
                Ok(CreateOutcome::ImagePulling { retry_after })
            }
            Ok(CreateOutcome::PullFailed(failure)) => {
                // Only the Local Supervisor's coded pull failure reaches a
                // waiting viewer as an image problem; an ordinary create
                // error stays an ordinary offline outcome.
                self.image_pull_failed(computer, &failure);
                Ok(CreateOutcome::PullFailed(failure))
            }
            Err(failure) => {
                // Never attribute an ordinary create error to the image: a
                // Cluster conflict or a timeout is not a failed download.
                self.image_create_failed(computer);
                Err(failure)
            }
        }
    }

    /// Starts a worker without a manual hold; the manager's tick uses it.
    async fn start(&self, computer: Id) -> Result<(), StartError> {
        self.client.start(computer, self.epoch()).await
    }

    /// Holds a Desktop awake because a User asked, and marks it starting.
    ///
    /// The manager creates the worker on its next tick and starts it; waking
    /// before the worker exists therefore waits for the manager instead of
    /// asking the Supervisor to start a container it has not created.
    pub async fn wake(&self, computer: Id) -> Result<(), String> {
        self.hold(computer);
        let transitioned = self
            .phases
            .lock()
            .map(|mut phases| {
                phases.insert(computer, WorkerPhase::Starting) != Some(WorkerPhase::Starting)
            })
            .unwrap_or(false);
        let cleared = self.clear_wake_failures_quiet(computer);
        if transitioned || cleared {
            self.notify_link_change(computer);
        }
        self.notify_demand_for(computer);
        Ok(())
    }

    /// Stops a Desktop and ends any manual hold.
    pub async fn stop(&self, computer: Id) -> Result<(), String> {
        self.clear_hold(computer);
        let result = self.stop_worker(computer).await;
        if result.is_ok() {
            // An explicit stop is the drain's goal reached early: the user or
            // Admin ended the Worker, so the Computer may start again later.
            self.clear_draining(computer);
        }
        result
    }

    /// Sends one stop to the Supervisor and records what this Space saw.
    ///
    /// It deliberately does not touch a manual hold: a Wake can land between
    /// the manager's snapshot and this call, and the hold it took must survive
    /// so the next pass starts the Worker again. Only an explicit stop — a
    /// User's, an Admin's, or a departure — ends the hold, and it goes through
    /// [`Self::stop`].
    pub(crate) async fn stop_worker(&self, computer: Id) -> Result<(), String> {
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
            self.forget_image_pull(computer);
            self.clear_start_failure(computer);
            self.reconciled(computer);
            if let Ok(mut runtime) = runtime.lock() {
                runtime.end_reset(computer);
            }
            if let Ok(mut phases) = self.phases.lock() {
                phases.remove(&computer);
            }
            self.clear_hold(computer);
            self.clear_draining(computer);
        }
        result
    }

    /// Clears a Worker's Workspace and waits until the Supervisor reports it
    /// complete. The Docker Supervisor answers synchronously; Kubernetes
    /// accepts the request and completes a cleanup Job in the background.
    ///
    /// On success, returns a [`WorkerResetLease`] keeping the tracking entry
    /// alive until the caller settles the command row in the record.
    pub async fn reset(
        &self,
        computer: Id,
        tracker_registered: Arc<std::sync::atomic::AtomicBool>,
        command: Id,
        result: serde_json::Value,
    ) -> Result<WorkerResetLease<'_>, ResetError> {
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
            command,
            result,
            before,
            target: None,
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: true,
            confirmed_complete: false,
        };
        {
            let mut resets = self.resets.lock().map_err(|_| {
                ResetError::Definitive("the reset registry is unavailable; reset again".to_owned())
            })?;
            resets.insert(op_id, tracking.clone());
        }
        // From here a cancelled caller owns recovery, not cleanup: the outer
        // guard must not release a mark whose Supervisor request may still run.
        tracker_registered.store(true, std::sync::atomic::Ordering::SeqCst);
        // A cancelled caller must not leave a foreground operation the manager
        // filters out: hand it to recovery when this future is dropped before
        // the result is known.
        struct HandoffOnCancel<'a> {
            runtime: &'a WorkerRuntime,
            op_id: Id,
            settled: bool,
        }
        impl Drop for HandoffOnCancel<'_> {
            fn drop(&mut self) {
                if !self.settled {
                    self.runtime.handoff_reset(self.op_id);
                    self.runtime.notify_demand();
                }
            }
        }
        let mut handoff = HandoffOnCancel {
            runtime: self,
            op_id,
            settled: false,
        };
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
        match result {
            Ok(()) => {
                tracking.confirmed_complete = true;
                self.save_reset_tracking(&tracking);
                handoff.settled = true;
                Ok(WorkerResetLease {
                    runtime: self,
                    computer,
                    op_id,
                    completed: false,
                })
            }
            Err(error) => {
                self.save_reset_tracking(&tracking);
                handoff.settled = true;
                if error.is_unknown() {
                    self.handoff_reset(op_id);
                    self.notify_demand();
                } else {
                    self.forget_reset(computer, op_id);
                }
                Err(error)
            }
        }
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
        let outcome = if tracking.confirmed_complete {
            Some(Ok(()))
        } else {
            match self.client.poll_reset(computer, &mut tracking).await {
                ResetPoll::Complete => {
                    tracking.confirmed_complete = true;
                    Some(Ok(()))
                }
                ResetPoll::Released => Some(Err(
                    "a newer reset generation replaced this operation".to_owned(),
                )),
                ResetPoll::Failed(error) if !error.is_unknown() => {
                    Some(Err(error.message().to_owned()))
                }
                ResetPoll::Failed(_)
                | ResetPoll::Invalid(_)
                | ResetPoll::Pending
                | ResetPoll::Unavailable => None,
            }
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
        // A confirmed completion also answers the original command. The row
        // must be settled before the mark is released and the pumps are
        // woken: once Runs can write to the Workspace again, an unsettled row
        // would let a same-id retry take it over and clear the new work.
        if outcome.is_ok()
            && let Err(error) = server
                .store
                .settle_command(tracking.command, tracking.result.clone())
                .await
        {
            // Keep the mark and the tracking, so the next pass retries the
            // settlement instead of releasing a Computer whose command id
            // would still be retryable.
            tracing::warn!(
                target: "neha::worker",
                event = "worker.reset.settle.failed",
                computer_id = %computer,
                command_id = %tracking.command,
                error_message = scrub_error(&error.to_string()).as_str(),
                "a confirmed Worker reset could not settle its command; the Computer stays reserved"
            );
            return;
        }
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        if let Ok(mut runtime) = server.runtime.lock() {
            if outcome.is_err() {
                runtime.mark_reset_failed(tracking.command);
            }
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
    supervisor_status_failure(operation, status, &body)
}

/// Formats a non-success status and its already-read body.
fn supervisor_status_failure(operation: &str, status: reqwest::StatusCode, body: &str) -> String {
    let detail = supervisor_body_error(body).unwrap_or_else(|| body.to_owned());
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

/// The readable `error` a Supervisor body carries, when it carries one.
fn supervisor_body_error(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.as_str())
                .map(str::to_owned)
        })
}

/// The stable `code` a Supervisor body carries, when it carries one.
///
/// The code is the only part of a `503` that tells the Local image wait apart
/// from a request-budget timeout, and it is what distinguishes a recorded pull
/// failure from every other `502`.
fn supervisor_body_code(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(|code| code.as_str())
                .map(str::to_owned)
        })
}

/// Starts the background lifecycle manager for one worker-backed Space.
pub fn spawn(server: Arc<SpaceServer>, runtime: Arc<WorkerRuntime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let config = runtime.config.clone();
        let mut state = ManagerState::default();

        // This process has seen no worker yet: every Hosted Computer starts
        // the projection's life asleep until the manager starts it.
        for (computer, _) in snapshot(&server) {
            runtime.set_phase(computer, WorkerPhase::Asleep);
        }
        // Subscribe before the loop: a channel connect or disconnect between a
        // pass and the wait must wake the manager without reacting to its own
        // view-only phase/failure broadcasts.
        let mut link_changes = server.links.channel_changes();
        let mut stopping = server.subscribe_stopping();
        // Hosted Compute settles on its own clock. A settlement that finds an
        // exhausted credit or a paused policy marks the Computer draining here,
        // and the next pass decides when its Worker may stop.
        let settle_every = config.compute_settle.max(Duration::from_millis(1));
        let mut settle =
            tokio::time::interval_at(tokio::time::Instant::now() + settle_every, settle_every);
        settle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The reconcile deadline is its own clock: an event or a completion
        // must not push it back, or a busy Space would never retry an idle
        // stop or re-read the clock without a trigger. Production keeps the
        // one-second floor; tests shorten it so a fixture does not pay it.
        let reconcile_every = config.reconcile_interval.max(Duration::from_millis(1));
        let mut reconcile = tokio::time::interval_at(
            tokio::time::Instant::now() + reconcile_every,
            reconcile_every,
        );
        reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // A task stays in flight until the loop applies its outcome, so a pass
        // never reads state older than a decision that already ran.
        let mut tasks: tokio::task::JoinSet<ManagerTask> = tokio::task::JoinSet::new();
        // The first pass provisions every Computer the Space already knows.
        let mut pass = Some(PassTrigger::Initial);
        loop {
            if server.is_closed() {
                drain(&mut tasks).await;
                return;
            }
            if let Some(trigger) = pass.take() {
                let manager = ManagerSpawn {
                    server: &server,
                    runtime: &runtime,
                    config: &config,
                };
                state.spawn_pass(&manager, &mut tasks, trigger);
            }
            // There is no barrier between passes: a Supervisor call for one
            // Desktop may still be running while another pass serves a later
            // Wake or channel change.
            let follow_up = tokio::select! {
                _ = runtime.wait_demand() => {
                    let (reset_all, reset_computers) = runtime.take_backoff_resets();
                    state.clear_error_backoff(reset_all, &reset_computers);
                    // Another resource spent the shared credit or one owner's
                    // monthly limit: the affected running Computers check
                    // again now, without waiting for their next slice.
                    let billing = runtime.take_billing_recheck();
                    if (billing.all || !billing.owners.is_empty())
                        && let Some(meter) = server.compute_meter()
                    {
                        let refusals = if billing.all {
                            meter.check_all_running(None).await
                        } else {
                            meter.check_all_running(Some(&billing.owners)).await
                        };
                        for (computer, refusal) in refusals {
                            let code = DrainCode::for_refusal(&refusal);
                            let reason = compute_drain_reason(&refusal);
                            runtime.mark_draining_with_code(computer, &reason, code);
                            // An exhausted or paused Worker stops under the
                            // processes it runs. Reap their durable rows and
                            // send each owner one terminal notice now, so no
                            // retry can wake a stopped Worker.
                            let server = Arc::clone(&server);
                            let reason = reason.clone();
                            tokio::spawn(async move {
                                server.reap_drained_background(computer, &reason).await;
                            });
                        }
                    }
                    pass = Some(PassTrigger::Event);
                    None
                }
                // Any Computer channel change re-runs the decisions that read
                // it, and resets error backoff only for the Computer that
                // changed (never for unrelated failing Computers).
                link_event = link_changes.recv() => {
                    if let Ok(computer) = link_event {
                        state.clear_error_backoff_for(computer);
                    }
                    pass = Some(PassTrigger::Event);
                    None
                }
                _ = reconcile.tick() => {
                    pass = Some(PassTrigger::Interval);
                    None
                }
                // A settlement refusal is Hosted Compute's stop signal: no new
                // Worker may start, and the queued Runs behind it end now
                // instead of waiting for a start that will be refused.
                _ = settle.tick() => {
                    if let Some(meter) = server.compute_meter() {
                        let mut just_refused = HashSet::new();
                        for (computer, refusal) in meter.settle_due().await {
                            let code = DrainCode::for_refusal(&refusal);
                            let reason = compute_drain_reason(&refusal);
                            runtime.mark_draining_with_code(computer, &reason, code);
                            let server = Arc::clone(&server);
                            let reason = reason.clone();
                            tokio::spawn(async move {
                                server.reap_drained_background(computer, &reason).await;
                            });
                            just_refused.insert(computer);
                            runtime.notify_demand();
                        }
                        // A drained Computer may be allowed again after the
                        // Operator funds the Space or lifts the pause. Only an
                        // asleep Computer is re-checked: one this tick just
                        // refused was checked already, and one whose Worker is
                        // still online is draining its grace instead of waiting
                        // for a recovery to wake it.
                        let waiting: Vec<Id> = runtime
                            .draining_computers()
                            .into_iter()
                            .filter(|computer| !just_refused.contains(computer))
                            .filter(|computer| !server.links.online(*computer))
                            .filter(|computer| runtime.phase(*computer) == WorkerPhase::Asleep)
                            .collect();
                        for computer in waiting {
                            // Re-check with the real identities the next
                            // admission will use, so a Member-triggered Run is
                            // admitted by the same rule its first step asked.
                            let Some((owner, acting)) =
                                compute_identities(&server, &runtime, computer)
                            else {
                                runtime.clear_draining(computer);
                                continue;
                            };
                            let generation = runtime.drain_generation(computer);
                            let admitted = meter.check_allowed(owner, acting).await.is_ok();
                            if admitted {
                                // A concurrent refusal may have replaced the
                                // mark while Billing awaited; only clear the
                                // generation this check actually admitted.
                                if let Some(generation) = generation {
                                    runtime.clear_draining_if_generation(computer, generation);
                                }
                                runtime.notify_demand();
                            }
                        }
                    }
                    None
                }
                // The Space stopped: no pass may start new Supervisor work.
                _ = stopping.recv() => {
                    drain(&mut tasks).await;
                    return;
                }
                joined = tasks.join_next_with_id(), if !tasks.is_empty() => {
                    match joined {
                        Some(Ok((task, ManagerTask::Computer(outcome)))) => {
                            let owed = state.finish_task(task);
                            state.apply(&server, &config, outcome);
                            owed
                        }
                        Some(Ok((task, ManagerTask::Reset))) => state.finish_task(task),
                        // A task that panicked leaves no decision to apply; the
                        // next trigger reads the Computer again instead of
                        // trusting a partial outcome.
                        Some(Err(error)) => {
                            let owed = state.finish_task(error.id());
                            tracing::warn!(
                                target: "neha::worker",
                                event = "worker.tick.failed",
                                "a worker reconcile task ended without an outcome"
                            );
                            owed
                        }
                        None => None,
                    }
                }
            };
            // Demand that arrived while its Computer was in flight gets a pass
            // for exactly that Computer as soon as its task ends. This must not
            // be a global pass: one completion would then re-mark another
            // in-flight Computer, and two completions could keep scheduling
            // each other after all external demand is gone.
            if let Some(computer) = follow_up {
                let manager = ManagerSpawn {
                    server: &server,
                    runtime: &runtime,
                    config: &config,
                };
                state.spawn_follow_up(&manager, &mut tasks, computer);
            }
        }
    })
}

/// Aborts and drains every in-flight task before the manager returns.
async fn drain(tasks: &mut tokio::task::JoinSet<ManagerTask>) {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

/// One in-flight manager task's result.
enum ManagerTask {
    /// A Computer's lifecycle decision.
    Computer(ComputerTickOutcome),
    /// A reset reconciliation, whose effects and logs are its own.
    Reset,
}

/// What asked the manager for a reconcile pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PassTrigger {
    /// The first pass after the Space starts.
    Initial,
    /// Demand or a channel change. A pass with this trigger that cannot serve
    /// an in-flight Computer owes it a follow-up pass.
    Event,
    /// The independent reconcile deadline.
    Interval,
}

/// The Space handles one Computer's manager task needs.
struct ManagerSpawn<'a> {
    server: &'a Arc<SpaceServer>,
    runtime: &'a Arc<WorkerRuntime>,
    config: &'a WorkerConfig,
}

/// The manager's per-Space state, changed only by the manager loop.
#[derive(Default)]
struct ManagerState {
    provisioned: HashSet<Id>,
    running: HashSet<Id>,
    stopped: HashSet<Id>,
    last_active: HashMap<Id, Instant>,
    /// When the manager last asked the Supervisor to start each Worker, so a
    /// Worker that is still connecting is not asked to start every pass.
    last_start: HashMap<Id, Instant>,
    /// Last warning emitted per Computer and when it was emitted, so sustained
    /// errors do not spam logs yet still re-surface on error change, recovery,
    /// or after [`WARN_REPEAT_INTERVAL`].
    warned: HashMap<Id, (String, Instant)>,
    /// Per-Computer exponential backoff for repeated background interval
    /// failures. Explicit demand/link events bypass this hold-off so a fresh
    /// Wake or Run retries immediately.
    error_backoff: HashMap<Id, ErrorBackoff>,
    /// Computers with a manager task in flight: one task per Computer.
    in_flight: HashSet<Id>,
    /// The Computer each in-flight task is deciding, so a panic or a drained
    /// task still releases it.
    task_computers: HashMap<tokio::task::Id, Id>,
    /// Computers a demand-triggered pass could not serve because a task was
    /// still in flight; their completion runs the pass they were owed.
    pending_pass: HashSet<Id>,
    /// Computers that received an explicit backoff reset while a task was in
    /// flight, so their follow-up pass runs immediately even if the in-flight
    /// task finished with an error.
    pending_backoff_reset: HashSet<Id>,
}

impl ManagerState {
    /// Clears error backoff for explicit Space-wide or per-Computer demand
    /// triggers, remembering resets for Computers currently in flight.
    fn clear_error_backoff(&mut self, all: bool, computers: &HashSet<Id>) {
        if all {
            self.error_backoff.clear();
            for computer in &self.in_flight {
                self.pending_backoff_reset.insert(*computer);
            }
            return;
        }
        for computer in computers {
            self.clear_error_backoff_for(*computer);
        }
    }

    /// Clears error backoff for one Computer, deferring to its follow-up pass
    /// if a task is already in flight.
    fn clear_error_backoff_for(&mut self, computer: Id) {
        self.error_backoff.remove(&computer);
        if self.in_flight.contains(&computer) {
            self.pending_backoff_reset.insert(computer);
        }
    }

    /// Spawns one task per Computer (and per pending reset) not in flight.
    ///
    /// A pass is not a barrier: tasks from earlier passes may still run, and
    /// this pass skips their Computers, so one Computer never has two manager
    /// operations at once.
    fn spawn_pass(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        trigger: PassTrigger,
    ) {
        let event = trigger == PassTrigger::Event;
        let respect_error_backoff = trigger != PassTrigger::Initial;
        let resetting = resetting_computers(manager.server, manager.runtime);
        let computers = snapshot(manager.server);
        // A reset owns the Computer's lifecycle decision until it completes,
        // and reconcile_reset wakes demand when it does, so a debt recorded
        // for a now-resetting Computer must not schedule another pass against
        // the reset. Debt for a Computer the record no longer holds is gone.
        for computer in &resetting {
            self.pending_pass.remove(computer);
        }
        self.pending_pass
            .retain(|computer| computers.iter().any(|(id, _)| id == computer));
        for computer in resetting.iter().copied() {
            if self.in_flight.contains(&computer) {
                continue;
            }
            let server = Arc::clone(manager.server);
            let runtime = Arc::clone(manager.runtime);
            let handle = tasks.spawn(async move {
                let _lifecycle = runtime.lock_lifecycle(computer).await;
                // A reset may have been requested before this Computer was
                // deleted; nothing is left to reconcile then.
                if computer_exists(&server, computer) {
                    runtime.reconcile_reset(&server, computer).await;
                }
                ManagerTask::Reset
            });
            self.claim_task(computer, handle.id());
        }
        for (computer, workspace) in computers {
            if resetting.contains(&computer) {
                continue;
            }
            let _ = self.spawn_computer(
                manager,
                tasks,
                computer,
                workspace,
                event,
                respect_error_backoff,
            );
        }
    }

    /// Spawns one Computer's lifecycle task from the manager's current state.
    ///
    /// Returns false when the Computer is already in flight or backing off an
    /// interval retry; an event pass then records the follow-up pass it is owed.
    fn spawn_computer(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        computer: Id,
        workspace: String,
        event: bool,
        respect_error_backoff: bool,
    ) -> bool {
        let now = Instant::now();
        if respect_error_backoff
            && !manager.server.links.online(computer)
            && self
                .error_backoff
                .get(&computer)
                .is_some_and(|backoff| now < backoff.retry_after)
        {
            return false;
        }
        if !self.begin_computer(computer, event) {
            return false;
        }
        // The manager's own decisions are this task's snapshot. The live state
        // a command or a channel change alters is read again under the lock
        // below; `last_active` falls back to the moment the task was spawned.
        let provisioned = self.provisioned.contains(&computer);
        let running = self.running.contains(&computer);
        let stopped = self.stopped.contains(&computer);
        let last_active = self.last_active.get(&computer).copied().unwrap_or(now);
        let last_start = self.last_start.get(&computer).copied();
        let always_on = manager.config.always_on;
        let idle = manager.config.idle;
        let server = Arc::clone(manager.server);
        let runtime = Arc::clone(manager.runtime);
        let handle = tasks.spawn(async move {
            // The whole decision runs under the Computer's lifecycle lock, so a
            // command that changes the same Computer waits for it.
            let _lifecycle = runtime.lock_lifecycle(computer).await;
            // The lock may have been queued behind a deletion, so the state
            // read before this wait can describe a Computer the record no
            // longer has. Never create a Worker for it.
            if !computer_exists(&server, computer) {
                return ManagerTask::Computer(ComputerTickOutcome::gone(computer));
            }
            // A reset may have taken the Computer while this task waited: a
            // foreground reset that hands off to the background reconciliation
            // releases the lifecycle lock while the reset still owns the
            // Computer. That reconciliation wakes demand when it ends, so this
            // pass must change nothing.
            if resetting_computers(&server, &runtime).contains(&computer) {
                return ManagerTask::Computer(ComputerTickOutcome::skipped(computer));
            }
            // Demand changed while this task waited: a Stop cleared the hold
            // and recorded Asleep, and a Wake may have taken a new hold. The
            // values read before the lock would restart a Worker a User just
            // stopped or skip one just woken, so re-read live demand and the
            // pull state here.
            let tick = ComputerTick {
                computer,
                workspace,
                provisioned,
                running,
                stopped,
                last_active,
                reconcile_pending: runtime.reconcile_pending(computer),
                held: runtime.held(computer),
                active: active_now(&server, computer),
                last_start,
                now: Instant::now(),
                always_on,
                idle,
            };
            let mut outcome = run_computer_tick(server, Arc::clone(&runtime), tick).await;
            // Publish the phase while the lifecycle lock is still held. A
            // command that changes this Computer after the task releases the
            // lock — a Stop, for one — must be the last word: writing the
            // phase later, when the manager loop applies the outcome, could
            // overwrite the Asleep that Stop already published.
            if let Some(phase) = outcome.phase.take() {
                runtime.set_phase(computer, phase);
            }
            ManagerTask::Computer(outcome)
        });
        self.claim_task(computer, handle.id());
        true
    }

    /// Spawns the one follow-up pass a Computer was owed when its task ended.
    ///
    /// The spawn is targeted at that Computer. A completion must never run a
    /// global pass: that pass would re-mark another in-flight Computer, and two
    /// completions could keep scheduling each other after all external demand
    /// is gone.
    fn spawn_follow_up(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        computer: Id,
    ) {
        if self.in_flight.contains(&computer) {
            // The in-flight task stays authoritative; keep the debt so its own
            // completion runs the follow-up.
            self.pending_pass.insert(computer);
            return;
        }
        if resetting_computers(manager.server, manager.runtime).contains(&computer) {
            // A reset owns the Computer, and it wakes demand when it ends.
            return;
        }
        let computers = snapshot(manager.server);
        let Some((_, workspace)) = computers.iter().find(|(id, _)| *id == computer).cloned() else {
            // The record no longer holds it: forget the stale state.
            self.forget(computer);
            manager
                .server
                .workers_running
                .store(self.running.len() as u64, Ordering::Relaxed);
            return;
        };
        let reset_backoff = self.pending_backoff_reset.remove(&computer);
        if reset_backoff {
            self.error_backoff.remove(&computer);
        }
        let _ = self.spawn_computer(manager, tasks, computer, workspace, false, !reset_backoff);
    }

    /// Records one spawned task as in flight for its Computer.
    fn claim_task(&mut self, computer: Id, task: tokio::task::Id) {
        self.in_flight.insert(computer);
        self.task_computers.insert(task, computer);
    }

    /// Claims a Computer for a lifecycle task.
    ///
    /// Returns false when a task is still in flight; an event-triggered pass
    /// then records that the Computer is owed a follow-up pass.
    fn begin_computer(&mut self, computer: Id, event: bool) -> bool {
        if self.in_flight.contains(&computer) {
            if event {
                self.pending_pass.insert(computer);
            }
            return false;
        }
        self.pending_pass.remove(&computer);
        self.in_flight.insert(computer);
        true
    }

    /// Releases the Computer a finished task decided.
    ///
    /// Returns the Computer when demand arrived while its task was in flight, so
    /// the caller spawns exactly that Computer's follow-up pass.
    fn finish_task(&mut self, task: tokio::task::Id) -> Option<Id> {
        let computer = self.task_computers.remove(&task)?;
        self.release_computer(computer)
    }

    /// Releases one Computer and reports it when it was owed a follow-up pass.
    fn release_computer(&mut self, computer: Id) -> Option<Id> {
        self.in_flight.remove(&computer);
        self.pending_pass.remove(&computer).then_some(computer)
    }

    /// Forgets every decision the manager holds for a Computer.
    fn forget(&mut self, computer: Id) {
        self.provisioned.remove(&computer);
        self.running.remove(&computer);
        self.stopped.remove(&computer);
        self.last_active.remove(&computer);
        self.last_start.remove(&computer);
        self.warned.remove(&computer);
        self.error_backoff.remove(&computer);
        self.pending_pass.remove(&computer);
        self.pending_backoff_reset.remove(&computer);
    }

    /// Applies one Computer task's decision to the manager's state.
    ///
    /// The phase is not applied here: the task publishes it under the
    /// lifecycle lock, before a command that changed this Computer could run.
    fn apply(&mut self, server: &SpaceServer, config: &WorkerConfig, outcome: ComputerTickOutcome) {
        let computer = outcome.computer;
        if outcome.skipped {
            // A reset owns the Computer and wakes demand when it ends: this
            // pass made no Supervisor call, so its stale snapshot must not
            // overwrite the state that reconciliation is about to settle.
            return;
        }
        if outcome.gone {
            // The record no longer holds the Computer: forget everything this
            // manager knew about it.
            self.forget(computer);
            server
                .workers_running
                .store(self.running.len() as u64, Ordering::Relaxed);
            return;
        }
        if outcome.provisioned {
            self.provisioned.insert(computer);
        } else {
            self.provisioned.remove(&computer);
        }
        if outcome.running {
            self.running.insert(computer);
        } else {
            self.running.remove(&computer);
        }
        if outcome.stopped {
            self.stopped.insert(computer);
        } else {
            self.stopped.remove(&computer);
        }
        self.last_active.insert(computer, outcome.last_active);
        if let Some(attempt) = outcome.start_attempted {
            self.last_start.insert(computer, attempt);
        }
        if let Some(error) = outcome.error {
            let now = Instant::now();
            warn_rate_limited(&mut self.warned, computer, &error, now);
            let entry = self.error_backoff.entry(computer).or_insert(ErrorBackoff {
                consecutive: 0,
                retry_after: now,
            });
            entry.consecutive = entry.consecutive.saturating_add(1);
            let delay = error_backoff_delay(config.reconcile_interval, entry.consecutive);
            entry.retry_after = now + delay;
        } else {
            self.warned.remove(&computer);
            self.error_backoff.remove(&computer);
        }
        server
            .workers_running
            .store(self.running.len() as u64, Ordering::Relaxed);
    }
}

/// Consecutive background tick failure state for one Computer.
#[derive(Clone, Copy, Debug)]
struct ErrorBackoff {
    consecutive: u32,
    retry_after: Instant,
}

/// Computes exponential backoff (`base * 2^(failures - 1)`) capped at
/// [`ERROR_BACKOFF_MAX`] (or `base` if `base` exceeds the cap).
fn error_backoff_delay(base: Duration, consecutive_failures: u32) -> Duration {
    let base = base.max(Duration::from_millis(1));
    let cap = ERROR_BACKOFF_MAX.max(base);
    let shift = consecutive_failures.saturating_sub(1).min(16);
    base.saturating_mul(1u32 << shift).min(cap)
}

/// One Computer's manager state when a reconcile tick starts.
struct ComputerTick {
    computer: Id,
    workspace: String,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_active: Instant,
    reconcile_pending: bool,
    held: bool,
    active: bool,
    last_start: Option<Instant>,
    now: Instant,
    always_on: bool,
    idle: Duration,
}

/// What one Computer's reconcile tick decided, applied by the manager loop.
struct ComputerTickOutcome {
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_active: Instant,
    /// The phase this tick decided.
    ///
    /// The task publishes it while it still holds the lifecycle lock and
    /// clears it before returning the outcome, so `apply` cannot overwrite a
    /// phase a later command published.
    phase: Option<WorkerPhase>,
    /// When this tick asked the Supervisor to start the Worker.
    start_attempted: Option<Instant>,
    /// A failure to warn about once for this Computer.
    error: Option<String>,
    /// The record no longer holds this Computer, so its manager state is
    /// pruned and no Supervisor call was made.
    gone: bool,
    /// A reset owns this Computer, so this task made no Supervisor call and
    /// the manager must apply nothing.
    skipped: bool,
}

impl ComputerTickOutcome {
    /// The outcome for a Computer a command deleted while this task waited.
    fn gone(computer: Id) -> Self {
        Self {
            computer,
            provisioned: false,
            running: false,
            stopped: false,
            last_active: Instant::now(),
            phase: None,
            start_attempted: None,
            error: None,
            gone: true,
            skipped: false,
        }
    }

    /// The outcome for a Computer whose reset owns its lifecycle while this
    /// task waited: no Supervisor call was made and no manager state changes.
    fn skipped(computer: Id) -> Self {
        Self {
            computer,
            provisioned: false,
            running: false,
            stopped: false,
            last_active: Instant::now(),
            phase: None,
            start_attempted: None,
            error: None,
            gone: false,
            skipped: true,
        }
    }
}

/// The Computer owner and the User a start acts for.
///
/// The User is the Run whose demand asked for the Worker, or the owner when a
/// manual Wake, Watch, or `always_on` asks for it. The manager only needs the
/// identity to ask the single billing authority; its refusal is always made
/// privacy-safe before it is relayed.
fn compute_identities(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> Option<(Id, Id)> {
    let state = server.state.read().ok()?;
    let owner = state.computers.get(&computer)?.owner;
    Some((owner, runtime.demand_acting(computer).unwrap_or(owner)))
}

/// Admits one Supervisor create or start through the Hosted Compute authority.
///
/// Only a path that would really ask the Supervisor calls this, so an idle
/// tick never reads the policy and a healthy Worker that needs no request
/// costs no database work.
async fn compute_admission(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> Option<crate::billing::ComputeRefusal> {
    let meter = server.compute_meter()?;
    let (owner, acting) = compute_identities(server, runtime, computer)?;
    meter
        .check_allowed(owner, acting)
        .await
        .err()
        .map(crate::billing::ComputeRefusal::privacy_safe)
}

/// The privacy-safe reason one manager-initiated drain records and relays.
///
/// A drain reason is not answered to the acting User: it reaches Computer
/// tool refusals and `ComputerView`s that any Member sharing the Bot can
/// read, so an owner's exact monthly amounts must never travel with it.
pub(crate) fn compute_drain_reason(refusal: &crate::billing::ComputeRefusal) -> String {
    refusal.clone().privacy_safe().message()
}

/// Places one Computer in draining after a refused create or start.
///
/// It does not end the Runs: a textual turn keeps working, and the next
/// Computer tool answers the reason while a paused or exhausted policy
/// refuses the Worker.
fn refuse_compute_start(
    runtime: &WorkerRuntime,
    computer: Id,
    refusal: crate::billing::ComputeRefusal,
) {
    let code = DrainCode::for_refusal(&refusal);
    let reason = compute_drain_reason(&refusal);
    runtime.mark_draining_with_code(computer, &reason, code);
    runtime.notify_demand();
}

/// The outcome for a tick that refused to create or start a Worker.
fn refused_outcome(
    server: &SpaceServer,
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_active: Instant,
) -> ComputerTickOutcome {
    ComputerTickOutcome {
        computer,
        provisioned,
        running,
        stopped,
        last_active,
        phase: Some(if server.links.online(computer) {
            WorkerPhase::Awake
        } else if running {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        }),
        start_attempted: None,
        error: None,
        gone: false,
        skipped: false,
    }
}

/// Stops one draining Computer when its last Action finished or its grace ended.
///
/// Until then the phase keeps reporting the Worker the Space still has: a
/// drain promises the stop, it does not claim the Desktop is already away.
#[allow(clippy::too_many_arguments)]
async fn drain_computer_tick(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_active: Instant,
    always_on: bool,
    now: Instant,
) -> ComputerTickOutcome {
    let pending = server.links.pending_actions(computer);
    let expired = runtime
        .drain_deadline(computer)
        .is_some_and(|deadline| now >= deadline);
    let phase = Some(if server.links.online(computer) {
        WorkerPhase::Awake
    } else if running {
        WorkerPhase::Starting
    } else {
        WorkerPhase::Asleep
    });
    if pending > 0 && !expired {
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_active,
            phase,
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
        };
    }
    // The Supervisor accepted a stop but the channel is still winding down.
    // Keep the drain and wait for the link change instead of issuing /stop
    // once per tick.
    if stopped && server.links.online(computer) {
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_active,
            phase: Some(WorkerPhase::Asleep),
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
        };
    }
    if !running && !server.links.online(computer) {
        // Nothing runs: a refused create never asked for a container, and an
        // earlier stop already put the Worker down. Without always_on a later
        // start asks admission again; with always_on the demand never goes
        // away, so the drain stays until the periodic re-check allows it
        // instead of retrying admission every second. A queued or textual Run
        // is not failed here: the next Computer tool answers the refusal.
        if !always_on && !runtime.has_run_demand(computer) {
            runtime.clear_draining(computer);
        }
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_active,
            phase: Some(WorkerPhase::Asleep),
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
        };
    }
    match supervised(computer, "stop", runtime.stop_worker(computer)).await {
        Ok(()) => {
            // Keep the drain until the channel is actually gone. A Worker
            // can acknowledge the stop while its connection is still sending
            // an Action; clearing now would admit that Action during the
            // shutdown window. An `always_on` Computer keeps the drain until
            // the periodic recovery check allows it.
            if !always_on && !runtime.has_run_demand(computer) && !server.links.online(computer) {
                runtime.clear_draining(computer);
            }
            ComputerTickOutcome {
                computer,
                provisioned,
                running: false,
                stopped: true,
                last_active,
                phase: Some(WorkerPhase::Asleep),
                start_attempted: None,
                error: None,
                gone: false,
                skipped: false,
            }
        }
        Err(failure) => ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_active,
            phase,
            start_attempted: None,
            error: Some(failure),
            gone: false,
            skipped: false,
        },
    }
}

/// Decides one Computer's create, ensure, start, or idle stop for one tick.
///
/// The task owns a snapshot of the manager's state, so concurrent tasks never
/// touch one another's decisions; the manager applies each outcome when it
/// arrives. The caller holds the Computer's lifecycle lock for the whole task.
async fn run_computer_tick(
    server: Arc<SpaceServer>,
    runtime: Arc<WorkerRuntime>,
    tick: ComputerTick,
) -> ComputerTickOutcome {
    let ComputerTick {
        computer,
        workspace,
        mut provisioned,
        mut running,
        mut stopped,
        mut last_active,
        reconcile_pending,
        held,
        active,
        last_start,
        now,
        always_on,
        idle,
    } = tick;
    let mut created_now = false;
    let mut phase = None;
    let mut start_attempted = None;
    let mut error = None;
    let mut waiting_pull = false;
    // A stop outside the manager records the reconcile mark but leaves the
    // manager's `running` and `last_start` from before it. This tick must not
    // treat the Worker as still up: a channel that has not dropped yet would
    // take the `running && online` shortcut, and the old `last_start` would
    // hold off the restart by its backoff. The mark is the evidence the
    // container is down, so the tick starts it again.
    if reconcile_pending {
        running = false;
    }
    let demand = always_on || active || held;
    let create_held = runtime
        .create_after(computer)
        .is_some_and(|after| now < after);
    // Hosted Compute revoked this Computer's eligibility. It takes no new
    // Worker, and the one it still has stops once its last Action finished or
    // the grace window ended.
    if runtime.is_draining(computer) {
        return drain_computer_tick(
            &server,
            &runtime,
            computer,
            provisioned,
            running,
            stopped,
            last_active,
            always_on,
            now,
        )
        .await;
    }

    if !provisioned {
        if create_held {
            // The Supervisor asked for a wait before its next create. A
            // demand or link event inside that window must not drive another
            // request, so the tick answers from the pull state alone.
            return ComputerTickOutcome {
                computer,
                provisioned,
                running,
                stopped,
                last_active,
                phase: Some(if demand {
                    WorkerPhase::Starting
                } else {
                    WorkerPhase::Asleep
                }),
                start_attempted,
                error,
                gone: false,
                skipped: false,
            };
        }
        // A refused create must not ask the Supervisor at all: the Worker
        // would be paid for from a credit or a policy that already said no.
        if demand && let Some(refusal) = compute_admission(&server, &runtime, computer).await {
            refuse_compute_start(&runtime, computer, refusal);
            return refused_outcome(
                &server,
                computer,
                provisioned,
                running,
                stopped,
                last_active,
            );
        }
        if demand && !server.links.online(computer) {
            runtime.set_phase(computer, WorkerPhase::Starting);
        }
        match token_for(&server, computer).await {
            Ok(token) => {
                match supervised_create(
                    computer,
                    "create",
                    runtime.create(computer, &workspace, &token),
                )
                .await
                {
                    Ok(CreateOutcome::Created) => {
                        provisioned = true;
                        created_now = true;
                        runtime.clear_start_failure(computer);
                        // A create makes the stopped container current: the
                        // stop's reconcile mark is settled here too, or the
                        // next tick would force a start against a Worker this
                        // create just started and send a second `/start`.
                        runtime.reconciled(computer);
                    }
                    Ok(CreateOutcome::ImagePulling { .. }) => {
                        // The Worker image is downloading. Reporting no error
                        // keeps the wait quiet until the pull ends, and the
                        // runtime's retry deadline holds off the next create.
                        phase = Some(if demand {
                            WorkerPhase::Starting
                        } else {
                            WorkerPhase::Asleep
                        });
                    }
                    Ok(CreateOutcome::PullFailed(failure)) => {
                        error = Some(failure);
                        phase = Some(WorkerPhase::Asleep);
                    }
                    Err(failure) => {
                        if demand {
                            runtime.record_start_failure(computer, &failure);
                        }
                        error = Some(failure);
                        phase = Some(WorkerPhase::Asleep);
                    }
                }
            }
            Err(failure) => {
                if demand {
                    runtime.record_start_failure(computer, &failure);
                }
                error = Some(failure);
                phase = Some(WorkerPhase::Asleep);
            }
        }
        if !provisioned {
            return ComputerTickOutcome {
                computer,
                provisioned,
                running,
                stopped,
                last_active,
                phase,
                start_attempted,
                error,
                gone: false,
                skipped: false,
            };
        }
    }

    if always_on || active || held {
        // Work, a watched screen, or a User's wake keeps the Desktop up.
        last_active = now;
        stopped = false;
        // A worker that slept may predate the current image or resources.
        // Reconcile before the wake: the Supervisor reuses a matching
        // container and replaces a stopped one on the same Workspace, so a
        // rebuilt image reaches this Computer without touching its files.
        // A stop can come from the manager, a User, or an Admin; `stop` marks
        // the Computer either way. The mark survives a Wake that sets the
        // phase to starting, so the next start always compares the container
        // with the current image and resources.
        let ensure_needed = !created_now && (reconcile_pending || !running);
        if ensure_needed && let Some(refusal) = compute_admission(&server, &runtime, computer).await
        {
            refuse_compute_start(&runtime, computer, refusal);
            return refused_outcome(
                &server,
                computer,
                provisioned,
                running,
                stopped,
                last_active,
            );
        }
        let mut ensured = true;
        if ensure_needed && create_held {
            // The image pull this ensure is waiting on is still running. The
            // container may be replaced when it lands, so starting the old one
            // now would put the wrong image back in service.
            waiting_pull = true;
            ensured = false;
        } else if ensure_needed {
            if !server.links.online(computer) {
                runtime.set_phase(computer, WorkerPhase::Starting);
            }
            match token_for(&server, computer).await {
                Ok(token) => {
                    match supervised_create(
                        computer,
                        "ensure",
                        runtime.create(computer, &workspace, &token),
                    )
                    .await
                    {
                        Ok(CreateOutcome::Created) => {
                            runtime.clear_start_failure(computer);
                            runtime.reconciled(computer);
                        }
                        Ok(CreateOutcome::ImagePulling { .. }) => {
                            // The image is downloading again; the next pass
                            // creates or checks the container when it lands.
                            waiting_pull = true;
                            ensured = false;
                        }
                        Ok(CreateOutcome::PullFailed(failure)) => {
                            error = Some(failure);
                            ensured = false;
                        }
                        Err(failure) => {
                            runtime.record_start_failure(computer, &failure);
                            error = Some(failure);
                            ensured = false;
                        }
                    }
                }
                Err(failure) => {
                    runtime.record_start_failure(computer, &failure);
                    error = Some(failure);
                    ensured = false;
                }
            }
        }
        if !ensured {
            phase = Some(if waiting_pull && demand {
                WorkerPhase::Starting
            } else {
                WorkerPhase::Asleep
            });
        } else {
            let online = server.links.online(computer);
            if running && online {
                // A healthy Worker receives no Supervisor request at all: one
                // online channel is the only evidence a running container
                // needs. The phase still follows the channel every tick.
                runtime.clear_wake_failures(computer);
                phase = Some(WorkerPhase::Awake);
            } else if !running
                || last_start
                    .is_none_or(|attempt| now.duration_since(attempt) >= START_RETRY_BACKOFF)
            {
                if let Some(refusal) = compute_admission(&server, &runtime, computer).await {
                    refuse_compute_start(&runtime, computer, refusal);
                    return refused_outcome(
                        &server,
                        computer,
                        provisioned,
                        running,
                        stopped,
                        last_active,
                    );
                }
                // A first start, a recovery after a failed start, or a
                // container that died outside this manager is healed here. A
                // Worker that is still connecting is not asked every tick.
                if !server.links.online(computer) {
                    runtime.set_phase(computer, WorkerPhase::Starting);
                }
                start_attempted = Some(now);
                match supervised_start(computer, runtime.start(computer)).await {
                    Ok(()) => {
                        runtime.clear_wake_failures(computer);
                        running = true;
                        phase = Some(if server.links.online(computer) {
                            WorkerPhase::Awake
                        } else {
                            WorkerPhase::Starting
                        });
                    }
                    Err(StartError::MissingContainer(_)) => {
                        // The container was removed outside this manager (e.g.
                        // Docker prune or Pod eviction). Self-heal inline once
                        // before reporting a start failure so waiting Runs are
                        // not aborted on a recoverable 404.
                        let recreated = match token_for(&server, computer).await {
                            Ok(token) => {
                                supervised_create(
                                    computer,
                                    "create",
                                    runtime.create(computer, &workspace, &token),
                                )
                                .await
                            }
                            Err(failure) => Err(failure),
                        };
                        match recreated {
                            Ok(CreateOutcome::Created) => {
                                runtime.reconciled(computer);
                                match supervised_start(computer, runtime.start(computer)).await {
                                    Ok(()) => {
                                        runtime.clear_wake_failures(computer);
                                        provisioned = true;
                                        running = true;
                                        phase = Some(if server.links.online(computer) {
                                            WorkerPhase::Awake
                                        } else {
                                            WorkerPhase::Starting
                                        });
                                    }
                                    Err(failure) => {
                                        let failure = failure.into_message();
                                        runtime.record_start_failure(computer, &failure);
                                        phase = Some(WorkerPhase::Asleep);
                                        provisioned = false;
                                        running = false;
                                        stopped = false;
                                        error = Some(failure);
                                    }
                                }
                            }
                            Ok(CreateOutcome::ImagePulling { .. }) => {
                                waiting_pull = true;
                                provisioned = false;
                                running = false;
                                phase = Some(if demand {
                                    WorkerPhase::Starting
                                } else {
                                    WorkerPhase::Asleep
                                });
                            }
                            Ok(CreateOutcome::PullFailed(failure)) => {
                                provisioned = false;
                                running = false;
                                phase = Some(WorkerPhase::Asleep);
                                error = Some(failure);
                            }
                            Err(failure) => {
                                runtime.record_start_failure(computer, &failure);
                                provisioned = false;
                                running = false;
                                stopped = false;
                                phase = Some(WorkerPhase::Asleep);
                                error = Some(failure);
                            }
                        }
                    }
                    Err(StartError::Failed(failure)) => {
                        runtime.record_start_failure(computer, &failure);
                        phase = Some(WorkerPhase::Asleep);
                        // Forget the provisioning so a future tick reconciles
                        // the container with the Supervisor before starting.
                        provisioned = false;
                        running = false;
                        stopped = false;
                        error = Some(failure);
                    }
                }
            } else {
                phase = Some(WorkerPhase::Starting);
            }
        }
    } else if !stopped && now.duration_since(last_active) >= idle {
        // Demand may have appeared after this pass read it: a Wake, a viewer,
        // a held screen, or queued work. Stopping would take the Desktop away
        // from it, so re-read the live demand immediately before the stop.
        if demanded(&server, &runtime, computer) {
            last_active = now;
        } else {
            // The idle path must not end a manual hold: a Wake that lands
            // while this Supervisor call is in flight still has to wake the
            // Worker on the next pass. Explicit stops go through `stop`.
            match supervised(computer, "stop", runtime.stop_worker(computer)).await {
                Ok(()) => {
                    stopped = true;
                    running = false;
                }
                Err(failure) => {
                    // A failed stop leaves the container in place. Removing
                    // the provisioning would make the next tick ask for a
                    // create while the Supervisor still has that container,
                    // and the create/409 avalanche is worse than retrying the
                    // stop: the next tick still finds it idle and tries again.
                    error = Some(failure);
                }
            }
        }
    }

    // A created Worker with no demand is not a starting Desktop, and a failed
    // first create is not one either: settle the phase instead of leaving the
    // Starting mark a pull made earlier.
    if !running {
        phase = Some(if waiting_pull && demand {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        });
    }

    ComputerTickOutcome {
        computer,
        provisioned,
        running,
        stopped,
        last_active,
        phase,
        start_attempted,
        error,
        gone: false,
        skipped: false,
    }
}

/// Returns the Hosted Computers and the Workspace each one mounts.
///
/// This is the pass-wide inventory. A single manager task checks demand for
/// its own Computer with [`active_now`] instead: building every Workspace for
/// every Computer would make a pass quadratic on a Space with many Computers.
fn snapshot(server: &SpaceServer) -> Vec<(Id, String)> {
    let Ok(state) = server.state.read() else {
        return Vec::new();
    };
    let Ok(runtime) = server.runtime.lock() else {
        return Vec::new();
    };
    state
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
        .collect()
}

/// Returns the Workspace path the Supervisor mounts for one Computer.
pub(crate) fn workspace_path(space_id: Option<&str>, computer: Id) -> String {
    match space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{computer}"),
        None => format!("workspaces/{computer}"),
    }
}

/// Whether this Computer has live Run demand or a User's screen.
///
/// A queued, waiting, or purely textual Run holds no demand. So does a screen
/// a client watches, and a screen a User still holds inside the reconnect
/// grace: stopping the container would take the desktop away from a User who
/// is still using it.
fn computer_active(screens: &crate::screens::Screens, demand: bool, computer: Id) -> bool {
    demand
        || screens
            .watched_bots()
            .iter()
            .any(|(known, _)| *known == computer)
        || screens.held().iter().any(|(known, _)| *known == computer)
}

/// Whether this Computer has work or a User's screen right now.
///
/// A manager task reads this under the Computer's lifecycle lock. A read
/// failure answers "no active work"; the idle path re-reads [`demanded`]
/// immediately before it stops, and that check keeps the Worker when the
/// state is unreadable.
fn active_now(server: &SpaceServer, computer: Id) -> bool {
    // An active managed process session is demand: a dev server or a long
    // build must not sleep the Worker underneath it.
    if server.process_sessions().active(computer) > 0 {
        return true;
    }
    let demand = server
        .worker_runtime
        .as_ref()
        .is_some_and(|runtime| runtime.has_run_demand(computer));
    computer_active(&server.screens, demand, computer)
}

/// Whether the record still holds this Computer.
///
/// A manager task captures its snapshot before it waits for the Computer's
/// lifecycle lock, so a deletion can commit while it is queued. It reads this
/// after acquiring the lock and never creates a Worker for a gone Computer.
fn computer_exists(server: &SpaceServer, computer: Id) -> bool {
    server
        .state
        .read()
        .map_or(true, |state| state.computers.contains_key(&computer))
}

/// The Computers whose reset reconciliation owns their lifecycle.
fn resetting_computers(server: &SpaceServer, runtime: &WorkerRuntime) -> Vec<Id> {
    let mut resetting: Vec<Id> = server
        .runtime
        .lock()
        .map(|runtime| runtime.resetting_computers.iter().copied().collect())
        .unwrap_or_default();
    resetting.extend(runtime.tracked_reset_computers());
    resetting.sort_unstable();
    resetting.dedup();
    resetting
}

/// Whether this Computer has live demand that must keep its Worker up.
///
/// The manager reads it again immediately before an idle stop: a Run, a
/// watcher, a held screen, or a Wake can appear after the pass's snapshot.
/// An unreadable state is not evidence of idleness, so it keeps the Worker.
fn demanded(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) -> bool {
    runtime.always_on()
        || runtime.held(computer)
        // A session holds the Worker the way a Run does: it has work to lose.
        || server.process_sessions().active(computer) > 0
        || computer_active(&server.screens, runtime.has_run_demand(computer), computer)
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
async fn supervised<F, T>(computer: Id, operation: &'static str, future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, operation);
    let result = future.instrument(span.clone()).await;
    record_worker_operation(
        &span,
        computer,
        operation,
        result.as_ref().err().map(String::as_str),
    );
    result
}

/// Runs one Supervisor `start` request inside a span and records its outcome.
async fn supervised_start<F>(computer: Id, future: F) -> Result<(), StartError>
where
    F: std::future::Future<Output = Result<(), StartError>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, "start");
    let result = future.instrument(span.clone()).await;
    record_worker_operation(
        &span,
        computer,
        "start",
        result.as_ref().err().map(StartError::message),
    );
    result
}

/// Runs one Worker create inside the operation span.
///
/// A coded pull failure is an `Ok` for the caller, which reports it to a
/// waiting viewer, but the download itself failed: the operation metric and
/// log count it as a failure, like any other failed create.
async fn supervised_create<F>(
    computer: Id,
    operation: &'static str,
    future: F,
) -> Result<CreateOutcome, String>
where
    F: std::future::Future<Output = Result<CreateOutcome, String>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, operation);
    let result = future.instrument(span.clone()).await;
    let error = match &result {
        Ok(CreateOutcome::PullFailed(message)) => Some(message.as_str()),
        Err(message) => Some(message.as_str()),
        Ok(CreateOutcome::Created | CreateOutcome::ImagePulling { .. }) => None,
    };
    record_worker_operation(&span, computer, operation, error);
    result
}

/// Opens the span one Supervisor operation is recorded under.
fn worker_operation_span(computer: Id, operation: &'static str) -> tracing::Span {
    tracing::info_span!(
        target: "neha::worker",
        "worker.operation",
        computer_id = %computer,
        operation,
        otel.kind = "client",
    )
}

/// Records one finished Supervisor operation and whether it failed.
fn record_worker_operation(
    span: &tracing::Span,
    computer: Id,
    operation: &'static str,
    error: Option<&str>,
) {
    let failed = error.is_some();
    crate::metrics::install().worker_operation(operation, if failed { "failed" } else { "ok" });
    span.in_scope(|| {
        if let Some(error) = error {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.operation",
                computer_id = %computer,
                operation,
                outcome = "failed",
                error_message = scrub_error(error).as_str(),
                "a worker operation failed"
            );
        } else {
            tracing::debug!(
                target: "neha::worker",
                event = "worker.operation",
                computer_id = %computer,
                operation,
                outcome = "ok",
                "a worker operation finished"
            );
        }
    });
}

/// Emits a scrubbed `worker.fail` warning when the error is new, changed, or
/// has persisted past [`WARN_REPEAT_INTERVAL`].
fn warn_rate_limited(
    warned: &mut HashMap<Id, (String, Instant)>,
    computer: Id,
    error: &str,
    now: Instant,
) {
    let scrubbed = scrub_error(error);
    let should_warn = match warned.get(&computer) {
        None => true,
        Some((last_error, last_at)) => {
            last_error != &scrubbed || now.duration_since(*last_at) >= WARN_REPEAT_INTERVAL
        }
    };
    if should_warn {
        tracing::warn!(
            target: "neha::worker",
            event = "worker.fail",
            computer_id = %computer,
            operation = "worker",
            error_message = scrubbed.as_str(),
            "a worker operation failed"
        );
        warned.insert(computer, (scrubbed, now));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use axum::Json;
    use axum::Router;
    use axum::http::{HeaderMap, Uri};
    use axum::response::IntoResponse as _;
    use axum::routing::{delete, get, post};
    use neha::id::Id;
    use serde_json::{Value, json};

    use super::{
        CreateOutcome, ManagerSpawn, ManagerState, ManagerTask, ResetError, ResetPoll,
        ResetPostOutcome, ResetStatusError, ResetTracking, START_RETRY_BACKOFF, SupervisorClient,
        WorkerConfig, WorkerPhase, WorkerRuntime, build_http_client, computer_active, snapshot,
        stop_space_workers, workspace_path,
    };
    use crate::computer_link::ComputerLinks;
    use crate::screens::Screens;
    use crate::state::SharedRuntime;
    use crate::state::State;

    /// Binds a port without listening on it.
    ///
    /// A connect is refused while the socket exists, and the port cannot be
    /// taken by another test process in the meantime, so a reconnect probe is
    /// deterministic instead of racing a free ephemeral port.
    fn refused_supervisor_addr() -> (socket2::Socket, std::net::SocketAddr) {
        let socket = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )
        .unwrap();
        socket
            .bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .unwrap();
        let address = socket.local_addr().unwrap().as_socket().unwrap();
        (socket, address)
    }

    /// Starts listening on a socket bound by [`refused_supervisor_addr`].
    fn listen_on(socket: socket2::Socket) -> tokio::net::TcpListener {
        socket.listen(1024).unwrap();
        socket.set_nonblocking(true).unwrap();
        let listener: std::net::TcpListener = socket.into();
        tokio::net::TcpListener::from_std(listener).unwrap()
    }

    #[test]
    fn a_drain_change_notifies_viewers_and_subscribed_clients() {
        let config = WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let links = Arc::new(ComputerLinks::new());
        runtime.set_link_table(Arc::downgrade(&links));
        let mut clients = links.changes();
        let mut viewers = runtime.drain_changes();
        let computer = Id::new();

        runtime.mark_draining(computer, "the Hosted Compute credit is exhausted");
        assert_eq!(clients.try_recv(), Ok(computer));
        assert!(
            viewers.has_changed().unwrap_or(false),
            "a viewer waiting for the Computer must wake on its drain"
        );
        viewers.borrow_and_update();

        // A repeated refusal is a new generation: a bind that awaited Billing
        // must observe it and must not clear the mark as stale.
        runtime.mark_draining(computer, "the Hosted Compute credit is exhausted");
        assert_eq!(clients.try_recv(), Ok(computer));
        assert!(viewers.has_changed().unwrap_or(false));
        viewers.borrow_and_update();

        runtime.clear_draining(computer);
        assert_eq!(clients.try_recv(), Ok(computer));
        assert!(
            viewers.has_changed().unwrap_or(false),
            "a viewer must also wake when the drain lifts"
        );
    }

    #[test]
    fn a_manager_drain_reason_never_carries_owner_amounts() {
        let refusal = crate::billing::ComputeRefusal::OwnerLimitExceeded {
            spent_micro_usd: 12_345_678,
            limit_micro_usd: 12_000_000,
            resets_at: neha::time::Timestamp::now(),
            for_owner: true,
        };
        let reason = super::compute_drain_reason(&refusal);
        assert!(
            !reason.contains('$') && !reason.contains("12,345") && !reason.contains("12.34"),
            "a manager drain reason leaked owner amounts: {reason}"
        );
        assert!(
            reason.contains("owner's monthly"),
            "the non-owner wording should explain whose limit stopped the Computer: {reason}"
        );
    }

    /// Each Hosted Compute refusal names the code a viewer reports.
    #[test]
    fn a_drain_code_names_the_hosted_compute_refusal() {
        use crate::billing::ComputeRefusal;

        let resets_at = neha::time::Timestamp::now();
        for (refusal, code) in [
            (ComputeRefusal::Paused, super::DrainCode::ComputePaused),
            (
                ComputeRefusal::SpaceSuspended,
                super::DrainCode::CreditSuspended,
            ),
            (
                ComputeRefusal::SpaceCreditExhausted {
                    granted_micro_usd: 1_000,
                    spent_micro_usd: 1_000,
                },
                super::DrainCode::CreditSuspended,
            ),
            (
                ComputeRefusal::OwnerLimitExceeded {
                    spent_micro_usd: 1_000,
                    limit_micro_usd: 1_000,
                    resets_at,
                    for_owner: true,
                },
                super::DrainCode::QuotaExceeded,
            ),
            (
                ComputeRefusal::StoreUnavailable,
                super::DrainCode::Unavailable,
            ),
        ] {
            assert_eq!(super::DrainCode::for_refusal(&refusal), code);
        }
    }

    /// A free-text drain keeps admitting clients with the compatibility code,
    /// while a coded drain reports the refusal that caused it.
    #[test]
    fn a_free_text_drain_defaults_to_the_quota_code() {
        let runtime = super::WorkerRuntime::new(super::WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            Duration::from_secs(60),
        ))
        .unwrap();
        let computer = Id::new();
        runtime.mark_draining(computer, "Hosted Compute is unavailable");
        let drain = runtime.drain(computer).expect("the Computer is draining");
        assert_eq!(drain.code, super::DrainCode::QuotaExceeded);
        assert_eq!(drain.reason, "Hosted Compute is unavailable");

        runtime.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
        assert_eq!(
            runtime.drain(computer).unwrap().code,
            super::DrainCode::ComputePaused
        );
    }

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

    #[tokio::test]
    async fn an_image_pull_answer_is_one_request_and_starts_the_wait() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/workers",
            post(move || {
                let counted = Arc::clone(&counted);
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::RETRY_AFTER, "2")],
                        Json(json!({
                            "error": "the Worker image is being pulled; retry in a moment",
                            "code": "image_pulling",
                        })),
                    )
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
        let computer = Id::new();

        let outcome = runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap();

        assert_eq!(
            outcome,
            CreateOutcome::ImagePulling {
                retry_after: Duration::from_secs(2)
            }
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "an image pull is one HTTP attempt, not the 25 ms retry loop"
        );
        assert!(runtime.pulling(computer));
        // The pull record does not write the phase: the tick that saw this
        // answer sets Starting or Asleep from live demand, so an idle Computer
        // does not flicker Starting on every pull-wait pass.
        assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
        assert!(
            runtime
                .create_after(computer)
                .is_some_and(|after| after > Instant::now()),
            "the Supervisor's Retry-After must hold off the next create"
        );
        assert_eq!(
            runtime.pull_failure(computer),
            None,
            "a pull in progress is not a failure"
        );
    }

    /// A Supervisor `Recreate` roll leaves no listening socket for several
    /// seconds. Both `send` and `post_reset` must retry connect refusals across
    /// the configured retry budget, and the production budget must span a real
    /// restart window without slowing down tests.
    #[tokio::test]
    async fn a_refused_supervisor_connection_takes_the_transient_retry() {
        assert!(
            super::ConnectRetryPolicy::production().budget >= Duration::from_secs(10),
            "production connect-retry budget must survive a Supervisor Recreate restart"
        );
        let (_refused, address) = refused_supervisor_addr();
        let budget = Duration::from_millis(80);
        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        )
        .with_connect_retry(Duration::from_millis(10), Duration::from_millis(30), budget);
        let client = SupervisorClient::new(&config).unwrap();

        let started = Instant::now();
        let request = client.client.get(format!("{}/v1/workers", client.base));
        let error = match client.send("start", request).await {
            Ok(_) => panic!("a refused connection must not answer the request"),
            Err(error) => error,
        };
        assert!(error.contains("could not connect"), "{error}");
        assert!(
            started.elapsed() >= budget,
            "send must retry refused connections across its connect-retry budget"
        );

        let post_started = Instant::now();
        let outcome = client.post_reset(Id::new(), 1).await;
        assert!(
            matches!(outcome, ResetPostOutcome::Unknown),
            "post_reset must fail closed to Unknown once connect retries exhaust: {outcome:?}"
        );
        assert!(
            post_started.elapsed() >= budget,
            "post_reset must retry refused connections across its connect-retry budget"
        );
    }

    #[tokio::test]
    async fn a_refused_supervisor_connection_recovers_in_send_and_post_reset() {
        let computer = Id::new();
        let (reserved, address) = refused_supervisor_addr();

        // Bring the Supervisor up mid-retry to simulate a Recreate restart.
        let server_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let listener = listen_on(reserved);
            let app = Router::new()
                .route("/v1/workers", get(|| async { axum::http::StatusCode::OK }))
                .route(
                    "/v1/workers/{computer}/reset",
                    post(|| async {
                        (
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"generation": 7})),
                        )
                    }),
                );
            let _ = axum::serve(listener, app).await;
        });

        let config = WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            Duration::from_secs(1),
        )
        .with_connect_retry(
            Duration::from_millis(10),
            Duration::from_millis(40),
            Duration::from_secs(2),
        );
        let client = SupervisorClient::new(&config).unwrap();

        let request = client.client.get(format!("{}/v1/workers", client.base));
        let reply = client
            .send("health", request)
            .await
            .expect("send must succeed once the Supervisor binds")
            .response("health")
            .unwrap();
        assert_eq!(reply.status(), reqwest::StatusCode::OK);
        server_task.abort();

        // Now repeat the same restart-recovery check for `post_reset`.
        let (reserved_reset, reset_address) = refused_supervisor_addr();
        let reset_server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let listener = listen_on(reserved_reset);
            let app = Router::new().route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 9})),
                    )
                }),
            );
            let _ = axum::serve(listener, app).await;
        });
        let reset_config = WorkerConfig::for_test(
            format!("http://{reset_address}"),
            "secret",
            false,
            Duration::from_secs(1),
        )
        .with_connect_retry(
            Duration::from_millis(10),
            Duration::from_millis(40),
            Duration::from_secs(2),
        );
        let reset_client = SupervisorClient::new(&reset_config).unwrap();
        assert!(matches!(
            reset_client.post_reset(computer, 1).await,
            ResetPostOutcome::Accepted(9)
        ));
        reset_server.abort();
    }

    #[tokio::test]
    async fn a_coded_pull_failure_ends_the_wait_for_a_viewer() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/workers",
            post(move || {
                let counted = Arc::clone(&counted);
                async move {
                    if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "2")],
                            Json(json!({
                                "error": "the Worker image is being pulled",
                                "code": "image_pulling",
                            })),
                        )
                            .into_response()
                    } else {
                        (
                            axum::http::StatusCode::BAD_GATEWAY,
                            Json(json!({
                                "error": "registry unreachable",
                                "code": "image_pull_failed",
                            })),
                        )
                            .into_response()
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
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let computer = Id::new();

        assert!(matches!(
            runtime
                .create(computer, "workspaces/test", "worker-token")
                .await
                .unwrap(),
            CreateOutcome::ImagePulling { .. }
        ));
        let outcome = runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap();

        let CreateOutcome::PullFailed(failure) = outcome else {
            panic!("expected a pull failure, got {outcome:?}");
        };
        assert!(failure.contains("registry unreachable"), "{failure}");
        assert!(!runtime.pulling(computer), "the pull wait has ended");
        assert_eq!(
            runtime
                .pull_failure(computer)
                .map(|(message, _)| message)
                .as_deref(),
            Some(failure.as_str()),
            "a waiting viewer reads this failure"
        );
    }

    #[tokio::test]
    async fn an_ordinary_create_failure_never_becomes_an_image_pull_failure() {
        // A Cluster conflict is not a failed download: a waiting viewer must
        // see the ordinary offline outcome, not `image_pull_failed`.
        let app = Router::new().route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CONFLICT,
                    Json(json!({"error": "epoch is stale"})),
                )
                    .into_response()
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
        let computer = Id::new();

        let failure = runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap_err();

        assert!(failure.contains("409"), "{failure}");
        assert_eq!(runtime.pull_failure(computer), None);
        assert!(!runtime.pulling(computer));
        assert_eq!(runtime.create_after(computer), None);
    }

    #[tokio::test]
    async fn a_created_worker_clears_the_pull_state() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/workers",
            post(move || {
                let counted = Arc::clone(&counted);
                async move {
                    if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "error": "the Worker image is being pulled",
                                "code": "image_pulling",
                            })),
                        )
                            .into_response()
                    } else {
                        (
                            axum::http::StatusCode::CREATED,
                            Json(json!({"container": "fake-worker"})),
                        )
                            .into_response()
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
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let computer = Id::new();

        assert!(matches!(
            runtime
                .create(computer, "workspaces/test", "worker-token")
                .await
                .unwrap(),
            CreateOutcome::ImagePulling { .. }
        ));
        assert_eq!(
            runtime
                .create(computer, "workspaces/test", "worker-token")
                .await
                .unwrap(),
            CreateOutcome::Created
        );

        assert!(!runtime.pulling(computer));
        assert_eq!(runtime.pull_failure(computer), None);
        assert_eq!(runtime.create_after(computer), None);
    }

    #[tokio::test]
    async fn an_idle_stop_keeps_a_manual_hold_but_an_explicit_stop_ends_it() {
        let app = Router::new().route(
            "/v1/workers/{computer}/stop",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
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
        let computer = Id::new();

        // The manager's idle stop must not erase a Wake that raced it: the
        // next pass has to see the hold and start the Worker again.
        runtime.hold(computer);
        runtime.stop_worker(computer).await.unwrap();
        assert!(runtime.held(computer), "an idle stop ended a manual hold");
        assert!(
            runtime.reconcile_pending(computer),
            "a stop marks the Worker for reconciliation"
        );

        // An explicit stop (a User's, an Admin's, or a departure) ends it.
        runtime.stop(computer).await.unwrap();
        assert!(!runtime.held(computer), "an explicit stop kept the hold");
    }

    #[test]
    fn an_event_pass_that_skips_an_in_flight_computer_owes_one_follow_up() {
        let computer = Id::new();
        let mut state = ManagerState::default();
        state.in_flight.insert(computer);

        // The independent interval deadline only skips the Computer: the next
        // deadline re-evaluates it, so no follow-up is owed.
        assert!(!state.begin_computer(computer, false));
        assert!(state.pending_pass.is_empty());

        // Demand that arrives while a task is in flight is owed a pass.
        assert!(!state.begin_computer(computer, true));
        assert!(state.pending_pass.contains(&computer));

        // The task's completion reports the follow-up exactly once.
        assert_eq!(state.release_computer(computer), Some(computer));
        assert_eq!(
            state.release_computer(computer),
            None,
            "a completion without new demand ran an extra pass"
        );

        // The follow-up pass spawns the task and clears the debt.
        assert!(state.begin_computer(computer, true));
        assert!(state.pending_pass.is_empty());
        assert!(state.in_flight.contains(&computer));
    }

    #[test]
    fn completing_one_computer_does_not_re_mark_another() {
        let (first, second) = (Id::new(), Id::new());
        let mut state = ManagerState::default();
        state.in_flight.insert(first);
        state.in_flight.insert(second);

        // One demand pass cannot serve either Computer, so each owes its own
        // follow-up.
        assert!(!state.begin_computer(first, true));
        assert!(!state.begin_computer(second, true));
        assert_eq!(state.pending_pass.len(), 2);

        // Completing the first reports only the first; the second's debt is
        // untouched, so one completion can never reschedule the other.
        assert_eq!(state.release_computer(first), Some(first));
        assert!(!state.pending_pass.contains(&first));
        assert!(state.pending_pass.contains(&second));
        assert!(!state.in_flight.contains(&first));
        assert!(state.in_flight.contains(&second));

        // Completing the second clears the last debt. Completions never create
        // new debt, so a settled manager stays settled.
        assert_eq!(state.release_computer(second), Some(second));
        assert!(state.pending_pass.is_empty());
        assert_eq!(state.release_computer(first), None);
        assert_eq!(state.release_computer(second), None);
        assert!(state.pending_pass.is_empty());
    }

    /// A fake Supervisor that records every create and action.
    ///
    /// Creates and actions succeed, so a test observes exactly the calls a
    /// manager tick made. A reset status read answers "none"; the reset POST
    /// loses its answer, which is the unknown result the manager hands off to
    /// the background reconciliation.
    async fn recording_supervisor() -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>)
    {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let created = Arc::clone(&calls);
        let acted = Arc::clone(&calls);
        let app = Router::new()
            .route(
                "/v1/workers",
                post(move |Json(body): Json<Value>| {
                    let created = Arc::clone(&created);
                    async move {
                        let computer = body["computer"].as_str().unwrap_or_default().to_owned();
                        created.lock().unwrap().push(format!("create {computer}"));
                        Json(json!({"container": "fake-worker"}))
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/{action}",
                post(
                    move |axum::extract::Path((computer, action)): axum::extract::Path<(
                        String,
                        String,
                    )>| {
                        let acted = Arc::clone(&acted);
                        async move {
                            acted.lock().unwrap().push(format!("{action} {computer}"));
                            axum::http::StatusCode::NO_CONTENT
                        }
                    },
                ),
            )
            .route(
                "/v1/workers/{computer}/reset",
                get(|| async { Json(json!({"state": "none", "generation": 0})) }).post(|| async {
                    (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({"error": "the write landed; the answer was lost"})),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}"), calls, task)
    }

    /// Opens a Space with one Hosted Computer the manager can decide on.
    async fn manager_space(
        supervisor: String,
    ) -> (
        tempfile::TempDir,
        Arc<crate::server::SpaceServer>,
        Arc<WorkerRuntime>,
        WorkerConfig,
        Id,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
        let config = WorkerConfig::for_test(supervisor, "secret", false, Duration::from_secs(3600));
        let runtime = WorkerRuntime::new(config.clone()).unwrap();
        let computer = Id::new();
        server.state.write().unwrap().computers.insert(
            computer,
            serde_json::from_value(json!({
                "id": computer,
                "owner": Id::new(),
                "kind": "hosted",
                "online": false,
                "workspace": format!("workspaces/{computer}"),
                "name": "Desktop",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );
        (directory, server, runtime, config, computer)
    }

    /// The calls the fake Supervisor recorded for one operation on a Computer.
    fn recorded_operations(
        calls: &Arc<Mutex<Vec<String>>>,
        operation: &str,
        computer: Id,
    ) -> usize {
        let expected = format!("{operation} {computer}");
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| **call == expected)
            .count()
    }

    /// Closes a Space opened by [`manager_space`] without a background manager.
    async fn close_space(server: &crate::server::SpaceServer) {
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    /// Runs one manager tick for a Computer and applies its outcome the way
    /// the manager loop does.
    async fn run_manager_tick(
        state: &mut ManagerState,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        server: &crate::server::SpaceServer,
        computer: Id,
    ) {
        assert!(state.spawn_computer(
            manager,
            tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));
        let Ok((task, joined)) = tasks
            .join_next_with_id()
            .await
            .expect("the manager task ends")
        else {
            panic!("the manager task panicked");
        };
        let owed = state.finish_task(task);
        assert!(owed.is_none(), "the tick unexpectedly owed a follow-up");
        let ManagerTask::Computer(outcome) = joined else {
            panic!("expected a Computer outcome");
        };
        state.apply(server, manager.config, outcome);
    }

    /// A manager task that queued behind a Stop must decide from live demand:
    /// the Worker a command stopped stays stopped and Asleep.
    #[tokio::test]
    async fn a_queued_manager_task_does_not_restart_a_worker_a_stop_ended() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        let mut state = ManagerState::default();
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state.last_active.insert(computer, Instant::now());
        // The start is outside the backoff window, so only a live read of the
        // stopped container tells the tick not to start the Worker again.
        state.last_start.insert(
            computer,
            Instant::now() - START_RETRY_BACKOFF - Duration::from_secs(1),
        );
        runtime.hold(computer);
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();
        // A Stop holds the lifecycle lock while it stops the Worker; the pass
        // has already snapshotted the held, running Computer, so its task
        // queues behind this guard.
        let lifecycle = runtime.lock_lifecycle_for_test(computer).await;
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));
        runtime.stop(computer).await.unwrap();
        let supervisor_calls = calls.lock().unwrap().clone();
        drop(lifecycle);

        let joined = tasks.join_next().await.expect("the queued task ends");
        let Ok(ManagerTask::Computer(outcome)) = joined else {
            panic!("expected a Computer outcome");
        };
        state.apply(&server, &config, outcome);

        assert_eq!(
            recorded_operations(&calls, "start", computer),
            0,
            "a queued manager task restarted the Worker a command stopped"
        );
        assert_eq!(
            *calls.lock().unwrap(),
            supervisor_calls,
            "the queued task made a Supervisor call against the stopped Worker"
        );
        assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
        assert_eq!(server.workers_running.load(Ordering::Relaxed), 0);
        supervisor_task.abort();
        close_space(&server).await;
    }

    /// A manager task that queued behind a reset must not create or start the
    /// Worker: a foreground reset that hands off to the background
    /// reconciliation still owns the Computer after releasing the lock.
    #[tokio::test]
    async fn a_queued_manager_task_does_not_touch_a_computer_the_reset_owns() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        let mut state = ManagerState::default();
        // The manager already knows the Worker is provisioned and running; a
        // skipped outcome must leave that bookkeeping alone instead of
        // applying its own empty snapshot.
        state.provisioned.insert(computer);
        state.running.insert(computer);
        let last_active = Instant::now() - Duration::from_secs(5);
        state.last_active.insert(computer, last_active);
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();
        let lifecycle = runtime.lock_lifecycle_for_test(computer).await;
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));
        // The reset loses its POST answer, so the Computer stays marked for the
        // background reconciliation; it releases the lifecycle lock with the
        // mark still in place.
        let error = runtime
            .reset(
                computer,
                Arc::new(std::sync::atomic::AtomicBool::new(true)),
                Id::new(),
                serde_json::json!({}),
            )
            .await
            .expect_err("the lost reset answer is unknown");
        assert!(error.is_unknown(), "{error:?}");
        drop(lifecycle);

        let joined = tasks.join_next().await.expect("the queued task ends");
        let Ok(ManagerTask::Computer(outcome)) = joined else {
            panic!("expected a Computer outcome");
        };
        assert!(
            outcome.skipped,
            "the queued task did not skip the Computer the reset owns"
        );
        state.apply(&server, &config, outcome);

        assert!(
            calls.lock().unwrap().is_empty(),
            "the queued task reached the Supervisor for a Computer being reset: {:?}",
            calls.lock().unwrap()
        );
        assert!(
            state.provisioned.contains(&computer),
            "the skipped outcome cleared the Computer's provisioning"
        );
        assert!(
            state.running.contains(&computer),
            "the skipped outcome cleared the Computer's running state"
        );
        assert!(state.stopped.is_empty());
        assert_eq!(
            state.last_active.get(&computer),
            Some(&last_active),
            "the skipped outcome overwrote the Computer's activity mark"
        );
        assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
        supervisor_task.abort();
        close_space(&server).await;
    }

    /// A Wake within the start backoff after a manual Stop starts the Worker
    /// now: the stop's reconcile mark says the container is down even though
    /// the manager still holds `running` and the old channel is up.
    #[tokio::test]
    async fn a_quick_rewake_after_a_stop_starts_the_worker_now() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        // The manager believes the Worker runs and started it a moment ago, and
        // the channel has not dropped yet.
        let mut state = ManagerState::default();
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state.last_active.insert(computer, Instant::now());
        state.last_start.insert(computer, Instant::now());
        let (frames, _frames) = tokio::sync::mpsc::channel(1);
        let _link = server.links.connect(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
        );
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();

        // A manual Stop, then a Wake well inside the two-second backoff.
        runtime.stop(computer).await.unwrap();
        runtime.wake(computer).await.unwrap();
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));

        let joined = tasks.join_next().await.expect("the manager task ends");
        let Ok(ManagerTask::Computer(outcome)) = joined else {
            panic!("expected a Computer outcome");
        };
        assert_eq!(
            recorded_operations(&calls, "start", computer),
            1,
            "a quick re-wake waited out the dead start's backoff"
        );
        assert!(outcome.start_attempted.is_some());
        assert_eq!(
            outcome.phase, None,
            "the task must publish the phase under the lifecycle lock"
        );
        assert_eq!(runtime.phase(computer), WorkerPhase::Awake);
        state.apply(&server, &config, outcome);
        assert!(!runtime.reconcile_pending(computer));
        assert!(state.running.contains(&computer));
        supervisor_task.abort();
        close_space(&server).await;
    }

    /// A phase the manager collects late must not overwrite a Stop that ran
    /// after the tick: the task publishes the phase under the lifecycle lock,
    /// so a later `apply` changes no phase.
    #[tokio::test]
    async fn a_collected_outcome_does_not_overwrite_a_later_stops_phase() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        let mut state = ManagerState::default();
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state.last_active.insert(computer, Instant::now());
        state.last_start.insert(computer, Instant::now());
        runtime.hold(computer);
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));
        let Ok((task, joined)) = tasks
            .join_next_with_id()
            .await
            .expect("the manager task ends")
        else {
            panic!("the manager task panicked");
        };
        state.finish_task(task);
        let ManagerTask::Computer(outcome) = joined else {
            panic!("expected a Computer outcome");
        };
        assert_eq!(
            runtime.phase(computer),
            WorkerPhase::Starting,
            "the task did not publish its phase under the lifecycle lock"
        );
        assert_eq!(
            outcome.phase, None,
            "the collected outcome still carries a phase to overwrite a Stop"
        );

        // A Stop lands between the task's decision and the manager collecting
        // its outcome. Applying the older outcome must not bring Starting back.
        runtime.stop(computer).await.unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![format!("stop {computer}")],
            "a phase-only tick made a Supervisor call"
        );
        assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
        state.apply(&server, &config, outcome);
        assert_eq!(
            runtime.phase(computer),
            WorkerPhase::Asleep,
            "applying a collected outcome overwrote the Stop's phase"
        );
        supervisor_task.abort();
        close_space(&server).await;
    }

    /// A fresh create settles the stop mark, so the next tick does not force a
    /// second start against the Worker this create just started.
    #[tokio::test]
    async fn a_create_settles_the_stop_mark_and_the_next_tick_starts_once() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        // The manager holds no provisioning entry (an earlier start failed) and
        // a Stop leaves its reconcile mark. The Stop is followed by a demand.
        let mut state = ManagerState::default();
        runtime.stop(computer).await.unwrap();
        runtime.wake(computer).await.unwrap();
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();

        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

        assert_eq!(
            recorded_operations(&calls, "start", computer),
            1,
            "the stop's stale reconcile mark forced a second start"
        );
        assert_eq!(
            recorded_operations(&calls, "create", computer),
            1,
            "the stop's stale reconcile mark forced a second create"
        );
        supervisor_task.abort();
        close_space(&server).await;
    }

    /// A quick re-wake with no channel must start the Worker even inside the
    /// start backoff: the stop's reconcile mark, not the old `last_start`,
    /// decides.
    #[tokio::test]
    async fn a_quick_rewake_without_a_channel_starts_the_worker_inside_the_backoff() {
        let (supervisor, calls, supervisor_task) = recording_supervisor().await;
        let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
        // The manager still holds the old running state and a start from a
        // moment ago, and the Worker has no channel.
        let mut state = ManagerState::default();
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state.last_active.insert(computer, Instant::now());
        state.last_start.insert(computer, Instant::now());
        runtime.stop(computer).await.unwrap();
        runtime.wake(computer).await.unwrap();
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            false,
        ));
        let joined = tasks.join_next().await.expect("the manager task ends");
        let Ok(ManagerTask::Computer(outcome)) = joined else {
            panic!("expected a Computer outcome");
        };

        assert_eq!(
            recorded_operations(&calls, "start", computer),
            1,
            "the offline re-wake waited out the dead start's backoff"
        );
        assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
        state.apply(&server, &config, outcome);
        assert!(state.running.contains(&computer));
        supervisor_task.abort();
        close_space(&server).await;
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
                    command: Id::new(),
                    result: serde_json::json!({}),
                    before: 0,
                    target: Some(1),
                    started: tokio::time::Instant::now(),
                    unreadable_since: None,
                    none_since: None,
                    saw_running: false,
                    foreground: false,
                    confirmed_complete: false,
                },
            );
            resets.insert(
                new_op,
                ResetTracking {
                    op_id: new_op,
                    computer,
                    command: Id::new(),
                    result: serde_json::json!({}),
                    before: 1,
                    target: Some(2),
                    started: tokio::time::Instant::now(),
                    unreadable_since: None,
                    none_since: None,
                    saw_running: false,
                    foreground: false,
                    confirmed_complete: false,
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
            command: Id::new(),
            result: serde_json::json!({}),
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: false,
            confirmed_complete: false,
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
            command: Id::new(),
            result: serde_json::json!({}),
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: false,
            confirmed_complete: false,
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
            command: Id::new(),
            result: serde_json::json!({}),
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now() - Duration::from_millis(60),
            unreadable_since: Some(tokio::time::Instant::now() - Duration::from_millis(60)),
            none_since: None,
            saw_running: false,
            foreground: false,
            confirmed_complete: false,
        };

        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Failed(ResetError::Definitive(message))
                if message.contains("lost the reset")
        ));
    }

    #[tokio::test]
    async fn a_cancelled_supervisor_reset_hands_tracking_to_recovery() {
        let computer = Id::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        let held = Arc::clone(&hold);
        let entered = Arc::new(tokio::sync::Notify::new());
        let posted = Arc::clone(&entered);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 1})) }).post(move || {
                let held = Arc::clone(&held);
                let posted = Arc::clone(&posted);
                async move {
                    posted.notify_one();
                    held.notified().await;
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 2})),
                    )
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
        let runtime = Arc::new(WorkerRuntime::new(config).unwrap());
        let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = {
            let runtime = Arc::clone(&runtime);
            let registered = Arc::clone(&registered);
            tokio::spawn(async move {
                let _ = runtime
                    .reset(computer, registered, Id::new(), serde_json::json!({}))
                    .await;
            })
        };
        entered.notified().await;
        assert!(
            registered.load(std::sync::atomic::Ordering::SeqCst),
            "the Supervisor tracker is registered before the posted request"
        );

        task.abort();
        let _ = task.await;
        let resets = runtime.resets.lock().unwrap();
        assert!(
            resets
                .values()
                .any(|tracking| tracking.computer == computer && !tracking.foreground),
            "a cancelled Supervisor reset is handed to the worker manager"
        );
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
                command: Id::new(),
                result: serde_json::json!({}),
                before: 0,
                target: Some(1),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: false,
                foreground: false,
                confirmed_complete: false,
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
                command: Id::new(),
                result: serde_json::json!({}),
                before: 0,
                target: Some(1),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: true,
                foreground: false,
                confirmed_complete: false,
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
        // The status read answers immediately; only the reset POST blocks.
        // Keep the client timeout well above a loaded host's status read and
        // far below the blocked POST, so the test observes the timeout it
        // names rather than a slow first read.
        client.client = Arc::new(
            reqwest::Client::builder()
                .timeout(Duration::from_millis(250))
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
        // The gate holds only the reset POST. Leave enough budget for the
        // preceding status GET on a loaded CI runner while still timing out
        // the POST that never answers.
        client.client = Arc::new(
            reqwest::Client::builder()
                .timeout(Duration::from_millis(250))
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
        let conflict = client.start(computer, 3).await.unwrap_err().into_message();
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
            computer_active(&screens, false, computer),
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
            !computer_active(&screens, false, computer),
            "after the grace the Computer has no demand left"
        );
    }

    #[test]
    fn a_drain_generation_changes_on_every_mark_and_clears_atomically() {
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            Duration::from_secs(60),
        ))
        .unwrap();
        let computer = Id::new();
        worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
        let first = worker.drain_generation(computer).unwrap();
        // The same reason marks a new refusal: a stale clear must not erase it.
        worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
        let second = worker.drain_generation(computer).unwrap();
        assert!(second > first);
        assert!(!worker.clear_draining_if_generation(computer, first));
        assert!(worker.is_draining(computer));
        assert!(worker.clear_draining_if_generation(computer, second));
        assert!(!worker.is_draining(computer));
        // A clear followed by a re-mark must not reuse a generation: a stale
        // clear with the pre-clear value cannot erase the new refusal.
        worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
        assert!(!worker.clear_draining_if_generation(computer, second));
        assert!(worker.is_draining(computer));
    }

    #[tokio::test]
    async fn a_run_demand_guard_keeps_and_releases_the_computer() {
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            Duration::from_secs(60),
        ))
        .unwrap();
        let computer = Id::new();
        let run = Id::new();
        let acting = Id::new();
        assert!(!worker.has_run_demand(computer));
        let guard = worker.acquire_run_demand(computer, run, acting);
        assert!(worker.has_run_demand(computer));
        assert_eq!(worker.demand_acting(computer), Some(acting));
        // A short-lived auxiliary runtime (a transfer target) holds a second
        // guard for the same pair; the demand survives the first drop.
        let auxiliary = worker.acquire_run_demand(computer, run, acting);
        drop(guard);
        assert!(worker.has_run_demand(computer));
        drop(auxiliary);
        assert!(!worker.has_run_demand(computer));
        assert_eq!(worker.demand_acting(computer), None);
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

        let computers = snapshot(&server);

        assert_eq!(
            computers,
            vec![(computer, workspace.to_string_lossy().into_owned())]
        );
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_supervisor_start_records_start_failure_backs_off_and_resets_on_recovery() {
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let fail_create = Arc::clone(&fail);
        let app = Router::new()
            .route(
                "/v1/workers",
                post(move || {
                    let fail_create = Arc::clone(&fail_create);
                    async move {
                        if fail_create.load(Ordering::SeqCst) {
                            (
                                axum::http::StatusCode::CONFLICT,
                                Json(
                                    json!({"error": "epoch 0 is older than the recorded epoch 1"}),
                                ),
                            )
                                .into_response()
                        } else {
                            axum::http::StatusCode::CREATED.into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/start",
                post(|| async { axum::http::StatusCode::NO_CONTENT }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
        let (_directory, server, runtime, config, computer) =
            manager_space(format!("http://{address}")).await;
        let config = config.with_reconcile_interval(Duration::from_secs(5));
        let mut state = ManagerState::default();
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();
        let failure_watch = runtime.start_failure_changes();

        runtime.wake(computer).await.unwrap();
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

        assert!(
            failure_watch.has_changed().unwrap_or(false),
            "a Supervisor create failure must notify waiting Hosted binds"
        );
        let (message, _) = runtime
            .start_failure(computer)
            .expect("the create failure is recorded as a start failure");
        assert!(message.contains("409 Conflict"), "{message}");
        assert!(message.contains("epoch 0 is older"), "{message}");
        assert_eq!(
            runtime.pull_failure(computer),
            None,
            "an ordinary create failure must not become an image pull failure"
        );

        // Background interval ticks back off while the backoff deadline has not elapsed.
        assert!(
            !state.spawn_computer(
                &manager,
                &mut tasks,
                computer,
                format!("workspaces/{computer}"),
                false,
                true,
            ),
            "interval retry must wait out the error backoff"
        );
        assert_eq!(
            super::error_backoff_delay(Duration::from_secs(1), 1),
            Duration::from_secs(1)
        );
        assert_eq!(
            super::error_backoff_delay(Duration::from_secs(1), 2),
            Duration::from_secs(2)
        );
        assert_eq!(
            super::error_backoff_delay(Duration::from_secs(1), 6),
            super::ERROR_BACKOFF_MAX
        );

        // Explicit event passes bypass the interval backoff; recovery clears
        // both the start failure and the backoff/warning state.
        fail.store(false, Ordering::SeqCst);
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            true,
            false,
        ));
        let Ok((task, ManagerTask::Computer(outcome))) = tasks.join_next_with_id().await.unwrap()
        else {
            panic!("expected a Computer outcome");
        };
        state.finish_task(task);
        state.apply(&server, &config, outcome);

        assert_eq!(runtime.start_failure(computer), None);
        assert!(!state.error_backoff.contains_key(&computer));
        assert!(!state.warned.contains_key(&computer));
        supervisor_task.abort();
        close_space(&server).await;
    }

    #[tokio::test]
    async fn a_missing_container_start_heals_via_recreate_without_recording_start_failure() {
        let starts = Arc::new(AtomicUsize::new(0));
        let creates = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::clone(&starts);
        let create_calls = Arc::clone(&creates);
        let app = Router::new()
            .route(
                "/v1/workers",
                post(move || {
                    let create_calls = Arc::clone(&create_calls);
                    async move {
                        create_calls.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::CREATED.into_response()
                    }
                }),
            )
            .route(
                "/v1/workers/{computer}/start",
                post(move || {
                    let start_calls = Arc::clone(&start_calls);
                    async move {
                        if start_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                axum::http::StatusCode::NOT_FOUND,
                                Json(json!({"error": "worker container not found"})),
                            )
                                .into_response()
                        } else {
                            axum::http::StatusCode::NO_CONTENT.into_response()
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
        let (_directory, server, runtime, config, computer) =
            manager_space(format!("http://{address}")).await;
        let mut state = ManagerState::default();
        // Manager believes the container was already provisioned and running,
        // but it disappeared externally (e.g. Docker prune / Pod eviction).
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state.last_start.insert(
            computer,
            Instant::now() - START_RETRY_BACKOFF - Duration::from_secs(1),
        );
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();

        runtime.wake(computer).await.unwrap();
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

        assert_eq!(creates.load(Ordering::SeqCst), 1);
        assert_eq!(starts.load(Ordering::SeqCst), 2);
        assert_eq!(
            runtime.start_failure(computer),
            None,
            "a recoverable 404 start must heal inline without recording start_failure"
        );
        assert!(state.provisioned.contains(&computer));
        assert!(state.running.contains(&computer));
        assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
        supervisor_task.abort();
        close_space(&server).await;
    }

    #[tokio::test]
    async fn error_backoff_is_per_computer_and_not_bypassed_by_demand_release() {
        let app = Router::new().route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CONFLICT,
                    Json(json!({"error": "epoch 0 is older than 1"})),
                )
                    .into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
        let (_directory, server, runtime, config, broken) =
            manager_space(format!("http://{address}")).await;
        let other = Id::new();
        let config = config.with_reconcile_interval(Duration::from_secs(5));
        let mut state = ManagerState::default();
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();

        let guard = runtime.acquire_run_demand(broken, Id::new(), Id::new());
        let (all, resets) = runtime.take_backoff_resets();
        assert!(!all && resets.contains(&broken));
        run_manager_tick(&mut state, &manager, &mut tasks, &server, broken).await;
        assert!(state.error_backoff.contains_key(&broken));

        // Dropping RunDemandGuard must not clear error backoff for `broken`.
        drop(guard);
        let (all, resets) = runtime.take_backoff_resets();
        state.clear_error_backoff(all, &resets);
        assert!(
            !state.spawn_computer(
                &manager,
                &mut tasks,
                broken,
                format!("workspaces/{broken}"),
                true,
                true,
            ),
            "releasing Run demand must not bypass error backoff"
        );

        // Waking an unrelated Computer must not clear `broken`'s error backoff.
        runtime.wake(other).await.unwrap();
        let (all, resets) = runtime.take_backoff_resets();
        state.clear_error_backoff(all, &resets);
        assert!(
            !state.spawn_computer(
                &manager,
                &mut tasks,
                broken,
                format!("workspaces/{broken}"),
                true,
                true,
            ),
            "waking another Computer must not bypass broken Computer's error backoff"
        );

        // Explicitly waking `broken` clears its backoff immediately.
        runtime.wake(broken).await.unwrap();
        let (all, resets) = runtime.take_backoff_resets();
        state.clear_error_backoff(all, &resets);
        assert!(state.spawn_computer(
            &manager,
            &mut tasks,
            broken,
            format!("workspaces/{broken}"),
            true,
            true,
        ));
        let _ = tasks.join_next().await;
        supervisor_task.abort();
        close_space(&server).await;
    }

    #[test]
    fn phase_and_start_failure_notify_clients_without_waking_channel_changes() {
        let config = WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            Duration::from_secs(1),
        );
        let runtime = WorkerRuntime::new(config).unwrap();
        let links = Arc::new(ComputerLinks::with_hosted_workers());
        runtime.set_link_table(Arc::downgrade(&links));
        let mut clients = links.changes();
        let mut channels = links.channel_changes();
        let computer = Id::new();

        // Transitioning phase notifies subscribed clients once per real change
        // and never feeds back into the manager's channel_changes receiver.
        runtime.set_phase(computer, WorkerPhase::Asleep);
        assert_eq!(clients.try_recv(), Ok(computer));
        runtime.set_phase(computer, WorkerPhase::Asleep);
        assert!(
            clients.try_recv().is_err(),
            "unchanged phase must not spam client notifications"
        );
        assert!(channels.try_recv().is_err());

        // Recording a start failure sets has_start_failure and notifies clients
        // once without waking channel_changes.
        runtime.record_start_failure(computer, "supervisor unreachable");
        assert!(runtime.has_start_failure(computer));
        assert_eq!(clients.try_recv(), Ok(computer));
        runtime.record_start_failure(computer, "supervisor still unreachable");
        assert!(
            clients.try_recv().is_err(),
            "repeated failure while already failed must not spam clients"
        );
        assert!(channels.try_recv().is_err());

        // Lazy Run demand immediately marks an asleep offline Computer Starting
        // with one notification while leaving failure records intact for any
        // concurrent bind waiter; `viewed_computer` hides `start_failed` while
        // `starting` is true.
        runtime.set_pull_failure_for_test(computer, "image pull failed");
        let _demand = runtime.acquire_run_demand(computer, Id::new(), Id::new());
        assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
        assert_eq!(clients.try_recv(), Ok(computer));
        assert!(
            clients.try_recv().is_err(),
            "lazy demand phase transition must emit one ComputerChanged"
        );
        assert!(
            channels.try_recv().is_err(),
            "view-only phase and failure changes must never trigger channel_changes"
        );
    }

    #[tokio::test]
    async fn idle_create_failure_and_recovery_never_leaves_start_failed_stuck() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/workers",
            post(move || {
                let counter = Arc::clone(&counter);
                async move {
                    if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"error": "supervisor booting"})),
                        )
                            .into_response()
                    } else {
                        (axum::http::StatusCode::CREATED, Json(json!({}))).into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
        let (_directory, server, runtime, config, computer) =
            manager_space(format!("http://{address}")).await;
        let config = config.with_reconcile_interval(Duration::from_millis(1));
        let mut state = ManagerState::default();
        let manager = ManagerSpawn {
            server: &server,
            runtime: &runtime,
            config: &config,
        };
        let mut tasks = tokio::task::JoinSet::new();

        // First idle boot tick fails while nobody demanded a wake: must not
        // latch start_failed onto a sleeping Computer.
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
        assert!(!runtime.has_start_failure(computer));

        // Even if a prior start failure was recorded, a successful create clears it.
        runtime.record_start_failure(computer, "stale failure");
        assert!(runtime.has_start_failure(computer));
        state.clear_error_backoff_for(computer);
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
        assert!(
            !runtime.has_start_failure(computer),
            "successful provision must clear any prior start failure even when idle"
        );

        // Explicit wake also clears a stale pull_failure.
        runtime.set_pull_failure_for_test(computer, "pull denied");
        assert!(runtime.has_start_failure(computer));
        runtime.wake(computer).await.unwrap();
        assert!(!runtime.has_start_failure(computer));

        supervisor_task.abort();
        close_space(&server).await;
    }
}
