//! Pure Worker Supervisor configuration, retry budgets, and protocol outcomes.
//!
//! The environment settings, idle and compute windows, archive timings, and
//! bounded connect-refusal retry policy shared by the Supervisor client.

use std::time::Duration;

use neha::cluster::CapacityPressure;

/// The default interval at which a billed Worker session settles Hosted
/// Compute usage.
pub const DEFAULT_COMPUTE_SETTLE_INTERVAL: Duration = Duration::from_secs(60);

/// How often the manager reads the Supervisor's capacity while this Space has
/// an idle online Worker that could be released under pressure.
pub const DEFAULT_PRESSURE_POLL_INTERVAL: Duration = Duration::from_secs(4);

/// Returns the Supervisor's base URL when the deployment named a usable one.
fn supervisor_url_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<String> {
    let value = lookup("NEHA_WORKER_SUPERVISOR_URL")?.into_string().ok()?;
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
    workers_disabled_from_lookup(|name| std::env::var_os(name))
}

/// Returns whether the Operator explicitly disabled the Worker subsystem from
/// a caller-supplied environment lookup.
#[doc(hidden)]
pub fn workers_disabled_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> bool {
    lookup("NEHA_WORKERS_DISABLED")
        .and_then(|value| value.into_string().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

/// The environment settings of a worker-backed Hosted Space.
#[derive(Clone)]
pub struct WorkerConfig {
    pub(crate) supervisor_url: String,
    pub(crate) supervisor_token: String,
    pub(crate) space_id: Option<String>,
    pub(crate) public_host: Option<String>,
    pub(crate) image: Option<String>,
    pub(crate) reset_lost_window: Duration,
    /// Total time [`crate::SupervisorClient::wait_for_reset`] polls before
    /// returning an unknown outcome.
    pub reset_timeout: Duration,
    pub(crate) reset_running_timeout: Duration,
    pub always_on: bool,
    pub idle: Duration,
    /// How long a Worker that only a silent Watcher check woke may stay idle.
    ///
    /// A Watcher's check is not interactive work: a quiet check that wakes a
    /// Desktop and then has nothing to do must not keep it billed for the full
    /// interactive idle window.
    pub watcher_idle: Duration,
    hosted_computers_per_user: u32,
    hosted_computers_per_space: u32,
    max_hosted_computers_per_user: Option<u32>,
    max_hosted_computers_per_space: Option<u32>,
    /// How often a billed Worker session settles and re-reads the policy.
    pub compute_settle: Duration,
    /// How long a draining Worker may keep serving in-flight requests.
    pub compute_drain_grace: Duration,
    /// How often an idle pass re-reads the clock and retries a failed stop.
    pub reconcile_interval: Duration,
    /// How often the manager reads the Supervisor's capacity while this Space
    /// has an idle online Worker that could be released under pressure.
    pub pressure_poll_interval: Duration,
    /// Whether deterministic per-Computer/per-Space jitter spreads queue
    /// polls, pressure polls, and pressured idle grace windows.
    pub jitter_enabled: bool,
    /// Bounded connect-refusal retry policy across a Supervisor `Recreate` window.
    pub(crate) connect_retry: ConnectRetryPolicy,
    /// The polling, timeout, and retry budget of Workspace archive and restore.
    pub workspace_archive: WorkspaceArchiveTimings,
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
            .field("reset_timeout", &self.reset_timeout)
            .field("reset_running_timeout", &self.reset_running_timeout)
            .field("always_on", &self.always_on)
            .field("idle", &self.idle)
            .field("watcher_idle", &self.watcher_idle)
            .field("hosted_computers_per_user", &self.hosted_computers_per_user)
            .field(
                "hosted_computers_per_space",
                &self.hosted_computers_per_space,
            )
            .field(
                "max_hosted_computers_per_user",
                &self.max_hosted_computers_per_user,
            )
            .field(
                "max_hosted_computers_per_space",
                &self.max_hosted_computers_per_space,
            )
            .field("compute_settle", &self.compute_settle)
            .field("compute_drain_grace", &self.compute_drain_grace)
            .field("reconcile_interval", &self.reconcile_interval)
            .field("pressure_poll_interval", &self.pressure_poll_interval)
            .field("jitter_enabled", &self.jitter_enabled)
            .field("connect_retry", &self.connect_retry)
            .field("workspace_archive", &self.workspace_archive)
            .finish()
    }
}

/// Bounded retry policy for Supervisor TCP connect refusals across a
/// `Recreate` restart window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectRetryPolicy {
    pub(crate) base: Duration,
    pub(crate) max_delay: Duration,
    pub(crate) budget: Duration,
}

impl ConnectRetryPolicy {
    pub(crate) const fn production() -> Self {
        Self {
            base: CONNECT_RETRY_BASE,
            max_delay: CONNECT_RETRY_MAX,
            budget: CONNECT_RETRY_BUDGET,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) const fn for_test() -> Self {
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

/// Total attempts for a mutating Supervisor request, including the first.
pub(crate) const SUPERVISOR_ATTEMPTS: usize = 4;
pub(crate) const SUPERVISOR_RETRY_BASE: Duration = Duration::from_millis(25);
pub(crate) const SUPERVISOR_RETRY_MAX: Duration = Duration::from_millis(250);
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
pub(crate) const DEFAULT_IMAGE_PULL_RETRY: Duration = Duration::from_secs(2);
pub(crate) const DEFAULT_RESET_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const DEFAULT_RESET_LOST_WINDOW: Duration = Duration::from_secs(30);
#[cfg(any(test, feature = "test-support"))]
const TEST_RESET_TIMEOUT: Duration = Duration::from_millis(150);
#[cfg(any(test, feature = "test-support"))]
const TEST_RESET_LOST_WINDOW: Duration = Duration::from_millis(50);
/// How long a reset that has reported `running` may keep running before the
/// Space stops treating it as progress.
///
/// The Supervisor's clear normally finishes in seconds; five minutes is long
/// enough for a large Workspace on a slow disk while still bounding a reset
/// whose Supervisor task died without settling its state.
pub(crate) const DEFAULT_RESET_RUNNING_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(crate) const RESET_POLL_BASE: Duration = Duration::from_millis(50);
pub(crate) const RESET_POLL_MAX: Duration = Duration::from_millis(500);

/// How long the manager waits with no event before it reconciles idle state.
///
/// Demand and Computer channel changes wake it sooner; this is the floor that
/// still retries a failed idle stop and re-reads the clock without an event.
const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);
/// The test reconcile interval: tests only need the manager's first decision.
#[cfg(any(test, feature = "test-support"))]
const TEST_RECONCILE_INTERVAL: Duration = Duration::from_millis(20);

/// The least time between `start` retries for a running Worker whose channel
/// is not up yet.
///
/// A Worker connects a fraction of a second after its container starts, so a
/// per-tick retry would spam the Supervisor during that window; two seconds
/// still heals a container that died outside this manager.
pub const START_RETRY_BACKOFF: Duration = Duration::from_secs(2);

/// The longest the Supervisor's pull `Retry-After` may hold off a create.
///
/// The header crosses a proxy and the Supervisor before it reaches this
/// process, so a broken or hostile value must not freeze one Computer's
/// Desktop for minutes between manager passes.
pub(crate) const IMAGE_PULL_RETRY_MAX: Duration = Duration::from_secs(30);

/// Maximum interval backoff between background manager retries after repeated
/// Supervisor failures for the same Computer.
pub const ERROR_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Minimum interval before repeating the same `worker.fail` warning for a
/// Computer that remains in an error state.
pub const WARN_REPEAT_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// The polling, timeout, and retry budget of Workspace archive and restore.
#[derive(Clone, Copy, Debug)]
pub struct WorkspaceArchiveTimings {
    /// How often the manager polls one Supervisor transfer status.
    pub poll: Duration,
    /// How long one archive attempt may run before the Space rolls it back.
    ///
    /// It exceeds the Supervisor transfer Job's 30-minute deadline so the Job
    /// is terminal before the Space gives up and retries.
    pub archive_timeout: Duration,
    /// The waiting budget of one restore, also the relaxed wake budget.
    pub restore_timeout: Duration,
    /// The pause after exhausted consecutive restore attempts.
    pub restore_retry: Duration,
    /// The pause after a Supervisor without the restore endpoint.
    pub restore_unsupported_retry: Duration,
    /// Consecutive restore attempts before pausing.
    pub restore_max_attempts: u32,
}

impl WorkspaceArchiveTimings {
    /// The production archive and restore budget.
    pub const fn production() -> Self {
        Self {
            poll: Duration::from_secs(2),
            archive_timeout: Duration::from_secs(40 * 60),
            restore_timeout: Duration::from_secs(5 * 60),
            restore_retry: Duration::from_secs(5 * 60),
            restore_unsupported_retry: Duration::from_secs(60 * 60),
            restore_max_attempts: 3,
        }
    }
}

impl WorkerConfig {
    /// Reads the deployment's worker settings, when it has any.
    ///
    /// Without a Supervisor URL the Space keeps the process-local Hosted
    /// Computer runtime: a Local Space and the desktop app stay unchanged.
    /// An explicit `NEHA_WORKERS_DISABLED=true` wins over a URL that is also
    /// present: the two settings are mutually exclusive, and the disabled
    /// value must never let a stray URL widen the deployment's policy.
    ///
    /// # Errors
    /// Returns an error when a configured Desktop ceiling is invalid or
    /// conflicts with another ceiling or a default quota.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    /// Reads the deployment's worker settings from a caller-supplied
    /// environment lookup.
    ///
    /// # Errors
    /// Returns an error when a configured Desktop ceiling is invalid or
    /// conflicts with another ceiling or a default quota.
    #[doc(hidden)]
    pub fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Option<Self>, String> {
        if workers_disabled_from_lookup(&mut lookup) {
            return Ok(None);
        }
        let Some(supervisor_url) = supervisor_url_from_lookup(&mut lookup) else {
            return Ok(None);
        };
        Self::from_supervisor_url_lookup(supervisor_url, lookup).map(Some)
    }

    /// Builds a [`WorkerConfig`] for an already-validated Supervisor base URL
    /// using a caller-supplied environment lookup.
    ///
    /// # Errors
    /// Returns an error when a configured Desktop ceiling is invalid or
    /// conflicts with another ceiling or a default quota.
    pub fn from_supervisor_url_lookup(
        supervisor_url: String,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, String> {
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
        // A Watcher keeps a shorter idle window than interactive work, but it
        // never starts one, so it can only keep a Worker up as long as the
        // interactive setting would.
        let watcher_idle = env_str(&mut lookup, "NEHA_WORKER_WATCHER_IDLE_SECONDS")
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(60))
            .min(idle);
        let hosted_computers_per_user = quota_from_lookup(
            &mut lookup,
            "NEHA_HOSTED_COMPUTERS_PER_USER",
            "NEHA_DESKTOPS_PER_USER",
            3,
        );
        let hosted_computers_per_space = quota_from_lookup(
            &mut lookup,
            "NEHA_HOSTED_COMPUTERS_PER_SPACE",
            "NEHA_DESKTOPS_PER_SPACE",
            10,
        );
        let max_hosted_computers_per_user = desktop_limit_from_lookup(
            &mut lookup,
            "NEHA_MAX_HOSTED_COMPUTERS_PER_USER",
            "NEHA_MAX_DESKTOPS_PER_USER",
        )?;
        let max_hosted_computers_per_space = desktop_limit_from_lookup(
            &mut lookup,
            "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE",
            "NEHA_MAX_DESKTOPS_PER_SPACE",
        )?;
        let image = env_str(&mut lookup, "NEHA_WORKER_IMAGE")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        let config = Self {
            supervisor_url,
            supervisor_token,
            space_id: None,
            public_host: None,
            image,
            reset_lost_window: DEFAULT_RESET_LOST_WINDOW,
            reset_timeout: DEFAULT_RESET_TIMEOUT,
            reset_running_timeout: DEFAULT_RESET_RUNNING_TIMEOUT,
            always_on,
            idle,
            watcher_idle,
            hosted_computers_per_user,
            hosted_computers_per_space,
            max_hosted_computers_per_user,
            max_hosted_computers_per_space,
            compute_settle: DEFAULT_COMPUTE_SETTLE_INTERVAL,
            compute_drain_grace: COMPUTE_DRAIN_GRACE,
            reconcile_interval: RECONCILE_INTERVAL,
            pressure_poll_interval: DEFAULT_PRESSURE_POLL_INTERVAL,
            jitter_enabled: true,
            connect_retry: ConnectRetryPolicy::production(),
            workspace_archive: WorkspaceArchiveTimings::production(),
        };
        config.validate_desktop_limits()?;
        Ok(config)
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
            reset_lost_window: TEST_RESET_LOST_WINDOW,
            reset_timeout: TEST_RESET_TIMEOUT,
            reset_running_timeout: DEFAULT_RESET_RUNNING_TIMEOUT,
            always_on,
            idle,
            watcher_idle: Duration::from_secs(60).min(idle),
            hosted_computers_per_user: 3,
            hosted_computers_per_space: 10,
            max_hosted_computers_per_user: None,
            max_hosted_computers_per_space: None,
            compute_settle: DEFAULT_COMPUTE_SETTLE_INTERVAL,
            compute_drain_grace: COMPUTE_DRAIN_GRACE,
            reconcile_interval: TEST_RECONCILE_INTERVAL,
            pressure_poll_interval: Duration::ZERO,
            jitter_enabled: false,
            connect_retry: ConnectRetryPolicy::for_test(),
            workspace_archive: WorkspaceArchiveTimings::production(),
        }
    }

    /// Overrides the Workspace archive and restore timing budget in a test.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_workspace_archive_timings(mut self, timings: WorkspaceArchiveTimings) -> Self {
        self.workspace_archive = timings;
        self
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

    /// Sets how often the manager polls Supervisor capacity for one test Space.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_pressure_poll_interval(mut self, interval: Duration) -> Self {
        self.pressure_poll_interval = interval;
        self
    }

    /// Enables or disables deterministic manager jitter for one test Space.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_jitter_enabled(mut self, enabled: bool) -> Self {
        self.jitter_enabled = enabled;
        self
    }

    /// Sets the interactive and Watcher idle windows for one test Space.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_idle(mut self, idle: Duration, watcher_idle: Duration) -> Self {
        self.idle = idle;
        self.watcher_idle = watcher_idle.min(idle);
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

    /// Sets how long `wait_for_reset` polls before returning an unknown
    /// outcome. Tests use a short deterministic budget.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_reset_timeout(mut self, timeout: Duration) -> Self {
        self.reset_timeout = timeout;
        self
    }

    /// Sets how long a reset that reported `running` may stay unfinished
    /// before it is failed. Tests use a short deterministic limit.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_reset_running_timeout(mut self, timeout: Duration) -> Self {
        self.reset_running_timeout = timeout;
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
        self.hosted_computers_per_user = per_user;
        self.hosted_computers_per_space = per_space;
        self
    }

    /// Sets the deployment's optional Desktop ceilings for a test Space.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_desktop_limit_ceilings(
        mut self,
        per_user: Option<u32>,
        per_space: Option<u32>,
    ) -> Self {
        self.max_hosted_computers_per_user = per_user;
        self.max_hosted_computers_per_space = per_space;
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
        (
            self.hosted_computers_per_user,
            self.hosted_computers_per_space,
        )
    }

    /// Returns the deployment's optional per-User and per-Space ceilings.
    ///
    /// A per-Space ceiling is also the implicit per-User ceiling when no
    /// explicit per-User ceiling was configured.
    #[must_use]
    pub fn desktop_limit_ceilings(&self) -> (Option<u32>, Option<u32>) {
        (
            self.max_hosted_computers_per_user
                .or(self.max_hosted_computers_per_space),
            self.max_hosted_computers_per_space,
        )
    }

    pub(crate) fn validate_desktop_limits(&self) -> Result<(), String> {
        if self.max_hosted_computers_per_user == Some(0) {
            return Err(
                "NEHA_MAX_HOSTED_COMPUTERS_PER_USER must be a positive whole number".to_owned(),
            );
        }
        if self.max_hosted_computers_per_space == Some(0) {
            return Err(
                "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE must be a positive whole number".to_owned(),
            );
        }
        let (max_user, max_space) = self.desktop_limit_ceilings();
        if let (Some(max_user), Some(max_space)) = (max_user, max_space)
            && max_user > max_space
        {
            return Err(format!(
                "NEHA_MAX_HOSTED_COMPUTERS_PER_USER ({max_user}) cannot exceed NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE ({max_space})"
            ));
        }
        if let Some(max_user) = max_user
            && self.hosted_computers_per_user > max_user
        {
            let ceiling_variable = if self.max_hosted_computers_per_user.is_some() {
                "NEHA_MAX_HOSTED_COMPUTERS_PER_USER"
            } else {
                "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE"
            };
            return Err(format!(
                "NEHA_HOSTED_COMPUTERS_PER_USER ({}) cannot exceed {ceiling_variable} ({max_user})",
                self.hosted_computers_per_user
            ));
        }
        if let Some(max_space) = max_space
            && self.hosted_computers_per_space > max_space
        {
            return Err(format!(
                "NEHA_HOSTED_COMPUTERS_PER_SPACE ({}) cannot exceed NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE ({max_space})",
                self.hosted_computers_per_space
            ));
        }
        Ok(())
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

/// Reads a Hosted Computer default quota, falling back to the legacy
/// `NEHA_DESKTOPS_*` variable when the canonical variable is unset.
fn quota_from_lookup(
    lookup: &mut dyn FnMut(&str) -> Option<std::ffi::OsString>,
    canonical: &str,
    legacy: &str,
    default: u32,
) -> u32 {
    let raw = match lookup(canonical) {
        Some(value) => Some(value),
        None => match lookup(legacy) {
            Some(value) => {
                tracing::warn!(
                    legacy_env = legacy,
                    canonical_env = canonical,
                    "deprecated environment variable is set; migrate to {canonical}"
                );
                Some(value)
            }
            None => None,
        },
    };
    raw.and_then(|value| value.into_string().ok())
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

/// Parses an explicitly configured Desktop ceiling; validation owns its bounds.
///
/// Falls back to `legacy` with a deprecation warning when `canonical` is unset.
fn desktop_limit_from_lookup(
    lookup: &mut dyn FnMut(&str) -> Option<std::ffi::OsString>,
    canonical: &str,
    legacy: &str,
) -> Result<Option<u32>, String> {
    let (name, raw) = match lookup(canonical) {
        Some(raw) => (canonical, raw),
        None => match lookup(legacy) {
            Some(raw) => {
                tracing::warn!(
                    legacy_env = legacy,
                    canonical_env = canonical,
                    "deprecated environment variable is set; migrate to {canonical}"
                );
                (legacy, raw)
            }
            None => return Ok(None),
        },
    };
    let value = raw
        .into_string()
        .map_err(|_| format!("{name} must be a positive whole number"))?;
    value
        .trim()
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{name} must be a positive whole number"))
}

/// What one Worker create did with the image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CreateOutcome {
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
pub enum StartError {
    /// The container no longer exists (`404 Not Found`), so the manager can
    /// self-heal by recreating and starting it once before reporting failure.
    MissingContainer(String),
    /// The Supervisor's Hosted Worker queue is full; the demand cannot wait.
    CapacityExhausted(String),
    /// Every other Supervisor error.
    Failed(String),
}

impl StartError {
    pub fn message(&self) -> &str {
        match self {
            Self::MissingContainer(message)
            | Self::CapacityExhausted(message)
            | Self::Failed(message) => message,
        }
    }

    pub fn into_message(self) -> String {
        match self {
            Self::MissingContainer(message)
            | Self::CapacityExhausted(message)
            | Self::Failed(message) => message,
        }
    }
}

/// What one Supervisor `start` request did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    /// The Worker was started, or was already running.
    Started {
        /// The capacity pressure the Supervisor reported with the answer.
        pressure: Option<CapacityPressure>,
    },
    /// No active slot is free; the Space waits and asks again.
    Queued {
        /// How long the Space should wait before asking again.
        retry_after: Duration,
        /// The Supervisor's capacity pressure.
        pressure: CapacityPressure,
        /// Why the Worker waits: `capacity_limit` or `cluster_capacity`.
        reason: Option<String>,
    },
}
