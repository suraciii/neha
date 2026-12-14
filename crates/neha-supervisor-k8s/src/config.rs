//! Startup configuration for the Kubernetes Supervisor.

use std::net::SocketAddr;
use std::time::Duration;

use url::Url;

/// Deployment upper bound for an apiserver request to finish after acceptance.
pub const APISERVER_REQUEST_TIMEOUT_SECS: u64 = 50;
/// Clock and scheduling margin added to the apiserver request upper bound.
pub const INTENT_WINDOW_MARGIN_SECS: u64 = 5;
/// Maximum time spent renewing an intent before its POST is allowed.
pub const INTENT_PREPARATION_BUDGET_SECS: u64 = 5;

/// The environment variable that forwards the Worker's orphan-disconnect window.
pub(crate) const WORKER_ORPHAN_DISCONNECT_ENV: &str = "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS";
/// The environment variable that enables Leader election between replicas.
pub(crate) const LEADER_ELECTION_ENV: &str = "NEHA_SUPERVISOR_LEADER_ELECTION";
/// The environment variable that advertises this Pod's reachable address.
pub(crate) const POD_ADDR_ENV: &str = "NEHA_POD_ADDR";
/// The environment variable that names this Pod.
pub(crate) const POD_ID_ENV: &str = "NEHA_POD_ID";
/// The environment variable that names the Pod's own namespace.
pub(crate) const POD_NAMESPACE_ENV: &str = "POD_NAMESPACE";
/// The default namespace of the Supervisor Pod and its leader Lease.
pub const DEFAULT_LEADER_NAMESPACE: &str = "neha-system";
/// The default leader Lease duration.
pub const DEFAULT_LEADER_LEASE_TTL: Duration = Duration::from_secs(15);
/// The default leader Lease renewal interval.
pub const DEFAULT_LEADER_RENEW_INTERVAL: Duration = Duration::from_secs(3);
/// The default local monotonic watchdog bound without a successful renewal.
pub const DEFAULT_LEADER_WATCHDOG: Duration = Duration::from_secs(8);
/// The default per-request bound for leader Lease reads and writes.
///
/// The Leader runtime also caps any configured bound at one third of the
/// Lease TTL so one unconfirmed Lease request can never outlive a valid Lease.
pub const DEFAULT_LEADER_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// The path of the ServiceAccount namespace token inside a Pod.
const SERVICE_ACCOUNT_NAMESPACE_PATH: &str =
    "/var/run/secrets/kubernetes.io/serviceaccount/namespace";

/// Default Worker PVC capacity.
const DEFAULT_WORKER_STORAGE_SIZE: &str = "5Gi";
/// Default Worker CPU request.
const DEFAULT_WORKER_CPU_REQUEST: &str = "250m";
/// Default Worker CPU limit.
const DEFAULT_WORKER_CPU_LIMIT: &str = "2";
/// Default Worker memory request.
const DEFAULT_WORKER_MEMORY_REQUEST: &str = "512Mi";
/// Default Worker memory limit.
const DEFAULT_WORKER_MEMORY_LIMIT: &str = "2Gi";
/// Default Worker ephemeral-storage limit.
const DEFAULT_WORKER_EPHEMERAL_STORAGE_LIMIT: &str = "1Gi";

/// Settings required to serve the Supervisor protocol.
#[derive(Clone, Debug)]
pub struct Config {
    namespace: String,
    token: String,
    worker_image: String,
    cleanup_image: String,
    space_url: String,
    public_host: Option<String>,
    runtime_class: Option<String>,
    storage_class: Option<String>,
    bind: SocketAddr,
    max_inflight: usize,
    intent_window_seconds: u64,
    intent_preparation_budget: Duration,
    worker_storage_size: String,
    worker_cpu_request: String,
    worker_cpu_limit: String,
    worker_memory_request: String,
    worker_memory_limit: String,
    worker_ephemeral_storage_limit: String,
    worker_orphan_disconnect_seconds: Option<u64>,
    leader_election: bool,
    pod_id: String,
    pod_addr: Option<SocketAddr>,
    leader_namespace: String,
    leader_lease_ttl: Duration,
    leader_renew_interval: Duration,
    leader_watchdog: Duration,
    leader_request_timeout: Duration,
}

impl Config {
    /// Builds settings from the process environment.
    ///
    /// `NEHA_SUPERVISOR_TOKEN`, `NEHA_WORKER_IMAGE`, and `NEHA_SPACE_URL` are
    /// required. The namespace defaults to `neha-workers`. `NEHA_PUBLIC_HOST`
    /// supplies the deployment domain used to validate hosted public Hosts.
    /// `NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS` is optional; when set it must be
    /// a positive number of seconds and is forwarded to every Worker.
    pub fn from_env() -> Result<Self, String> {
        let token = required("NEHA_SUPERVISOR_TOKEN")?;
        let worker_image = required("NEHA_WORKER_IMAGE")?;
        let space_url = required("NEHA_SPACE_URL")?;
        let parsed =
            Url::parse(&space_url).map_err(|_| "NEHA_SPACE_URL is not a URL".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("NEHA_SPACE_URL must be an HTTP(S) URL".to_owned());
        }
        let public_host = optional("NEHA_PUBLIC_HOST")?;
        let bind = std::env::var("NEHA_SUPERVISOR_BIND")
            .unwrap_or_else(|_| "0.0.0.0:8787".to_owned())
            .parse()
            .map_err(|_| "NEHA_SUPERVISOR_BIND is not a socket address".to_owned())?;
        let namespace = std::env::var("NEHA_K8S_WORKER_NAMESPACE")
            .unwrap_or_else(|_| "neha-workers".to_owned());
        if namespace.trim().is_empty() {
            return Err("NEHA_K8S_WORKER_NAMESPACE must not be empty".to_owned());
        }
        let max_inflight = std::env::var("NEHA_SUPERVISOR_MAX_INFLIGHT")
            .unwrap_or_else(|_| "64".to_owned())
            .parse::<usize>()
            .map_err(|_| "NEHA_SUPERVISOR_MAX_INFLIGHT is not a number".to_owned())?;
        if max_inflight == 0 {
            return Err("NEHA_SUPERVISOR_MAX_INFLIGHT must be greater than zero".to_owned());
        }
        if max_inflight > tokio::sync::Semaphore::MAX_PERMITS {
            return Err("NEHA_SUPERVISOR_MAX_INFLIGHT exceeds the supported limit".to_owned());
        }
        let intent_window_seconds = std::env::var("NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS")
            .unwrap_or_else(|_| "60".to_owned())
            .parse::<u64>()
            .map_err(|_| "NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS is not a number".to_owned())?;
        if intent_window_seconds
            < APISERVER_REQUEST_TIMEOUT_SECS
                + INTENT_WINDOW_MARGIN_SECS
                + INTENT_PREPARATION_BUDGET_SECS
        {
            return Err(
                "NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS is shorter than the apiserver request bound plus margin"
                    .to_owned(),
            );
        }
        let worker_storage_size =
            env_quantity("NEHA_WORKER_STORAGE_SIZE", DEFAULT_WORKER_STORAGE_SIZE)?;
        let worker_cpu_request =
            env_quantity("NEHA_WORKER_CPU_REQUEST", DEFAULT_WORKER_CPU_REQUEST)?;
        let worker_cpu_limit = env_quantity("NEHA_WORKER_CPU_LIMIT", DEFAULT_WORKER_CPU_LIMIT)?;
        let worker_memory_request =
            env_quantity("NEHA_WORKER_MEMORY_REQUEST", DEFAULT_WORKER_MEMORY_REQUEST)?;
        let worker_memory_limit =
            env_quantity("NEHA_WORKER_MEMORY_LIMIT", DEFAULT_WORKER_MEMORY_LIMIT)?;
        let worker_ephemeral_storage_limit = env_quantity(
            "NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT",
            DEFAULT_WORKER_EPHEMERAL_STORAGE_LIMIT,
        )?;
        let worker_orphan_disconnect_seconds = env_optional_seconds(WORKER_ORPHAN_DISCONNECT_ENV)?;
        let leader_election = env_bool(LEADER_ELECTION_ENV, false)?;
        let pod_addr = env_pod_addr()?;
        if leader_election && pod_addr.is_none() {
            return Err(format!(
                "{POD_ADDR_ENV} is required when {LEADER_ELECTION_ENV} is true"
            ));
        }
        let pod_id = env_pod_id();
        if leader_election && !valid_pod_id(&pod_id) {
            return Err(format!(
                "{POD_ID_ENV} or HOSTNAME must name this Pod when {LEADER_ELECTION_ENV} is true"
            ));
        }
        let leader_namespace = leader_namespace();
        if leader_namespace.trim().is_empty() {
            return Err("the Supervisor Pod namespace must not be empty".to_owned());
        }
        ensure_request_within_limit(
            "NEHA_WORKER_CPU_REQUEST",
            &worker_cpu_request,
            "NEHA_WORKER_CPU_LIMIT",
            &worker_cpu_limit,
        )?;
        ensure_request_within_limit(
            "NEHA_WORKER_MEMORY_REQUEST",
            &worker_memory_request,
            "NEHA_WORKER_MEMORY_LIMIT",
            &worker_memory_limit,
        )?;
        Ok(Self {
            namespace,
            token,
            cleanup_image: std::env::var("NEHA_CLEANUP_IMAGE")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| worker_image.clone()),
            worker_image,
            space_url,
            public_host,
            runtime_class: optional("NEHA_WORKER_RUNTIME_CLASS")?,
            storage_class: optional("NEHA_WORKER_STORAGE_CLASS")?,
            bind,
            max_inflight,
            intent_window_seconds,
            intent_preparation_budget: Duration::from_secs(INTENT_PREPARATION_BUDGET_SECS),
            worker_storage_size,
            worker_cpu_request,
            worker_cpu_limit,
            worker_memory_request,
            worker_memory_limit,
            worker_ephemeral_storage_limit,
            worker_orphan_disconnect_seconds,
            leader_election,
            pod_id,
            pod_addr,
            leader_namespace,
            leader_lease_ttl: DEFAULT_LEADER_LEASE_TTL,
            leader_renew_interval: DEFAULT_LEADER_RENEW_INTERVAL,
            leader_watchdog: DEFAULT_LEADER_WATCHDOG,
            leader_request_timeout: DEFAULT_LEADER_REQUEST_TIMEOUT,
        })
    }

    /// Builds deterministic settings for an embedded Supervisor or test.
    #[must_use]
    pub fn new(namespace: impl Into<String>, token: impl Into<String>) -> Self {
        let namespace = namespace.into();
        let token = token.into();
        Self {
            namespace,
            token,
            worker_image: "neha-worker:test".to_owned(),
            cleanup_image: "neha-worker:test".to_owned(),
            space_url: "http://neha-gateway.neha-system.svc.cluster.local".to_owned(),
            public_host: None,
            runtime_class: None,
            storage_class: None,
            bind: "127.0.0.1:0"
                .parse()
                .expect("loopback with port zero parses"),
            max_inflight: 64,
            intent_window_seconds: 60,
            intent_preparation_budget: Duration::from_secs(INTENT_PREPARATION_BUDGET_SECS),
            worker_storage_size: DEFAULT_WORKER_STORAGE_SIZE.to_owned(),
            worker_cpu_request: DEFAULT_WORKER_CPU_REQUEST.to_owned(),
            worker_cpu_limit: DEFAULT_WORKER_CPU_LIMIT.to_owned(),
            worker_memory_request: DEFAULT_WORKER_MEMORY_REQUEST.to_owned(),
            worker_memory_limit: DEFAULT_WORKER_MEMORY_LIMIT.to_owned(),
            worker_ephemeral_storage_limit: DEFAULT_WORKER_EPHEMERAL_STORAGE_LIMIT.to_owned(),
            worker_orphan_disconnect_seconds: None,
            leader_election: false,
            pod_id: String::new(),
            pod_addr: None,
            leader_namespace: DEFAULT_LEADER_NAMESPACE.to_owned(),
            leader_lease_ttl: DEFAULT_LEADER_LEASE_TTL,
            leader_renew_interval: DEFAULT_LEADER_RENEW_INTERVAL,
            leader_watchdog: DEFAULT_LEADER_WATCHDOG,
            leader_request_timeout: DEFAULT_LEADER_REQUEST_TIMEOUT,
        }
    }

    /// Returns the Worker namespace.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Returns the shared Supervisor token.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Returns the default Worker image.
    #[must_use]
    pub fn worker_image(&self) -> &str {
        &self.worker_image
    }

    /// Returns the image used by reset Jobs.
    #[must_use]
    pub fn cleanup_image(&self) -> &str {
        &self.cleanup_image
    }

    /// Returns the in-cluster gateway URL injected into Workers.
    #[must_use]
    pub fn space_url(&self) -> &str {
        &self.space_url
    }

    /// Returns the deployment's default public Host.
    #[must_use]
    pub fn public_host(&self) -> Option<&str> {
        self.public_host.as_deref()
    }

    /// Returns the deployment domain derived from the default public Host.
    #[must_use]
    pub fn public_base(&self) -> Option<&str> {
        self.public_host
            .as_deref()
            .map(|host| host.split_once(':').map_or(host, |(hostname, _)| hostname))
    }

    /// Returns the configured RuntimeClass.
    #[must_use]
    pub fn runtime_class(&self) -> Option<&str> {
        self.runtime_class.as_deref()
    }

    /// Returns the configured StorageClass.
    #[must_use]
    pub fn storage_class(&self) -> Option<&str> {
        self.storage_class.as_deref()
    }

    /// Returns the HTTP listen address.
    #[must_use]
    pub fn bind(&self) -> SocketAddr {
        self.bind
    }

    /// Returns the bounded number of accepted in-flight operations.
    #[must_use]
    pub fn max_inflight(&self) -> usize {
        self.max_inflight
    }

    /// Returns how long an unresolved write intent fences conflicting operations.
    #[must_use]
    pub fn intent_window_seconds(&self) -> u64 {
        self.intent_window_seconds
    }

    /// Returns the maximum intent preparation time before a POST is allowed.
    #[must_use]
    pub fn intent_preparation_budget(&self) -> Duration {
        self.intent_preparation_budget
    }

    /// Returns the capacity of each Worker PVC.
    #[must_use]
    pub fn worker_storage_size(&self) -> &str {
        &self.worker_storage_size
    }

    /// Returns the CPU request of a Worker Pod.
    #[must_use]
    pub fn worker_cpu_request(&self) -> &str {
        &self.worker_cpu_request
    }

    /// Returns the CPU limit of a Worker Pod.
    #[must_use]
    pub fn worker_cpu_limit(&self) -> &str {
        &self.worker_cpu_limit
    }

    /// Returns the memory request of a Worker Pod.
    #[must_use]
    pub fn worker_memory_request(&self) -> &str {
        &self.worker_memory_request
    }

    /// Returns the memory limit of a Worker Pod.
    #[must_use]
    pub fn worker_memory_limit(&self) -> &str {
        &self.worker_memory_limit
    }

    /// Returns the ephemeral-storage limit of a Worker Pod.
    #[must_use]
    pub fn worker_ephemeral_storage_limit(&self) -> &str {
        &self.worker_ephemeral_storage_limit
    }

    /// Returns the configured Worker orphan-disconnect window in seconds.
    ///
    /// `None` means the Supervisor forwards no value and the Worker keeps its
    /// own default.
    #[must_use]
    pub fn worker_orphan_disconnect_seconds(&self) -> Option<u64> {
        self.worker_orphan_disconnect_seconds
    }

    /// Returns whether this replica participates in Leader election.
    #[must_use]
    pub fn leader_election(&self) -> bool {
        self.leader_election
    }

    /// Returns this Pod's name, used as the leader identity prefix.
    #[must_use]
    pub fn pod_id(&self) -> &str {
        &self.pod_id
    }

    /// Returns this Pod's address, advertised in the leader Lease.
    #[must_use]
    pub fn pod_addr(&self) -> Option<SocketAddr> {
        self.pod_addr
    }

    /// Returns the namespace of the Supervisor Pod and its leader Lease.
    #[must_use]
    pub fn leader_namespace(&self) -> &str {
        &self.leader_namespace
    }

    /// Returns the configured leader Lease duration.
    #[must_use]
    pub fn leader_lease_ttl(&self) -> Duration {
        self.leader_lease_ttl
    }

    /// Returns the configured leader Lease renewal interval.
    #[must_use]
    pub fn leader_renew_interval(&self) -> Duration {
        self.leader_renew_interval
    }

    /// Returns the local monotonic watchdog bound without a successful renewal.
    #[must_use]
    pub fn leader_watchdog(&self) -> Duration {
        self.leader_watchdog
    }

    /// Returns the per-request bound for leader Lease reads and writes.
    #[must_use]
    pub fn leader_request_timeout(&self) -> Duration {
        self.leader_request_timeout
    }

    /// Sets the unresolved-write intent window for embedded tests.
    #[must_use]
    pub fn with_intent_window_seconds(mut self, seconds: u64) -> Self {
        self.intent_window_seconds = seconds;
        self
    }

    /// Sets the intent preparation budget for embedded tests.
    #[must_use]
    pub fn with_intent_preparation_budget(mut self, budget: Duration) -> Self {
        self.intent_preparation_budget = budget;
        self
    }

    /// Sets the default Worker image.
    #[must_use]
    pub fn with_worker_image(mut self, image: impl Into<String>) -> Self {
        self.worker_image = image.into();
        self.cleanup_image = self.worker_image.clone();
        self
    }

    /// Sets the RuntimeClass used by Worker and cleanup Pods.
    #[must_use]
    pub fn with_runtime_class(mut self, runtime_class: impl Into<String>) -> Self {
        self.runtime_class = Some(runtime_class.into());
        self
    }

    /// Sets the gateway URL injected into Workers.
    #[must_use]
    pub fn with_space_url(mut self, space_url: impl Into<String>) -> Self {
        self.space_url = space_url.into();
        self
    }

    /// Sets the default public Host and its derived deployment domain.
    #[must_use]
    pub fn with_public_host(mut self, public_host: impl Into<String>) -> Self {
        self.public_host = Some(public_host.into());
        self
    }

    /// Sets the Worker PVC capacity for embedded tests.
    #[must_use]
    pub fn with_worker_storage_size(mut self, storage_size: impl Into<String>) -> Self {
        self.worker_storage_size = storage_size.into();
        self
    }

    /// Sets the Worker StorageClass for embedded tests.
    #[must_use]
    pub fn with_worker_storage_class(mut self, storage_class: impl Into<String>) -> Self {
        self.storage_class = Some(storage_class.into());
        self
    }

    /// Sets the Worker ephemeral-storage limit for embedded tests.
    #[must_use]
    pub fn with_worker_ephemeral_storage_limit(mut self, limit: impl Into<String>) -> Self {
        self.worker_ephemeral_storage_limit = limit.into();
        self
    }

    /// Sets the Worker orphan-disconnect window for embedded tests.
    #[must_use]
    pub fn with_worker_orphan_disconnect_seconds(mut self, seconds: u64) -> Self {
        self.worker_orphan_disconnect_seconds = Some(seconds);
        self
    }

    /// Enables Leader election for this replica.
    #[must_use]
    pub fn with_leader_election(mut self, pod_id: impl Into<String>, pod_addr: SocketAddr) -> Self {
        self.leader_election = true;
        self.pod_id = pod_id.into();
        self.pod_addr = Some(pod_addr);
        self
    }

    /// Sets the namespace of the Supervisor Pod and its leader Lease.
    #[must_use]
    pub fn with_leader_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.leader_namespace = namespace.into();
        self
    }

    /// Sets the leader Lease timing for embedded tests.
    #[must_use]
    pub fn with_leader_timing(
        mut self,
        lease_ttl: Duration,
        renew_interval: Duration,
        watchdog: Duration,
    ) -> Self {
        self.leader_lease_ttl = lease_ttl;
        self.leader_renew_interval = renew_interval;
        self.leader_watchdog = watchdog;
        self
    }

    /// Sets the per-request bound for leader Lease reads and writes.
    ///
    /// The Leader runtime caps it at one third of the Lease TTL.
    #[must_use]
    pub fn with_leader_request_timeout(mut self, timeout: Duration) -> Self {
        self.leader_request_timeout = timeout;
        self
    }
}

fn required(name: &str) -> Result<String, String> {
    let value = std::env::var(name)
        .map_err(|_| format!("{name} is required"))?
        .trim()
        .to_owned();
    if value.is_empty() {
        return Err(format!("{name} is required"));
    }
    Ok(value)
}

fn optional(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_owned())),
        Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    }
}

/// Reads one positive Kubernetes resource quantity, or its default.
fn env_quantity(name: &str, default: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(raw) => {
            let raw = raw.trim();
            positive_quantity(name, raw)?;
            Ok(raw.to_owned())
        }
        Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    }
}

/// Reads one optional positive whole-seconds value.
fn env_optional_seconds(name: &str) -> Result<Option<u64>, String> {
    match std::env::var(name) {
        Ok(raw) => positive_seconds(name, &raw).map(Some),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    }
}

/// Reads one boolean environment variable, or its default.
fn env_bool(name: &str, default: bool) -> Result<bool, String> {
    match std::env::var(name) {
        Ok(raw) => match raw.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(format!("{name} must be true or false, not {other:?}")),
        },
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    }
}

/// Reads and validates the Pod's advertised address when present.
fn env_pod_addr() -> Result<Option<SocketAddr>, String> {
    match std::env::var(POD_ADDR_ENV) {
        Ok(raw) => {
            let address = raw
                .trim()
                .parse::<SocketAddr>()
                .map_err(|_| format!("{POD_ADDR_ENV} is not a socket address"))?;
            validate_pod_address(address)?;
            Ok(Some(address))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{POD_ADDR_ENV} is not UTF-8")),
    }
}

/// Refuses a Pod address another replica or Gateway could not route to.
fn validate_pod_address(address: SocketAddr) -> Result<(), String> {
    if neha::cluster::is_unspecified_ip(address.ip()) {
        return Err(format!(
            "{POD_ADDR_ENV} must not use an unspecified IP address"
        ));
    }
    if address.port() == 0 {
        return Err(format!("{POD_ADDR_ENV} must name a non-zero port"));
    }
    Ok(())
}

/// Reads the Pod name from the explicit override or the Downward API hostname.
fn env_pod_id() -> String {
    std::env::var(POD_ID_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Returns whether a Pod name can form a leader identity prefix.
fn valid_pod_id(pod_id: &str) -> bool {
    !pod_id.is_empty()
        && !pod_id.contains('@')
        && !pod_id.chars().any(|character| character.is_whitespace())
}

/// Resolves the Pod's namespace from its environment, ServiceAccount file, or default.
fn leader_namespace() -> String {
    if let Ok(namespace) = std::env::var(POD_NAMESPACE_ENV) {
        let trimmed = namespace.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(contents) = std::fs::read_to_string(SERVICE_ACCOUNT_NAMESPACE_PATH) {
        let trimmed = contents.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    DEFAULT_LEADER_NAMESPACE.to_owned()
}

/// Parses a positive whole number of seconds.
fn positive_seconds(name: &str, raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| format!("{name} must be a positive number of seconds, not {raw:?}"))
}

/// Parses one Kubernetes resource quantity into its base-unit value.
pub(crate) fn quantity_value(raw: &str) -> Option<f64> {
    let digits = raw.strip_prefix('+').unwrap_or(raw);
    if digits.starts_with('-') {
        return None;
    }
    let number_end = digits
        .char_indices()
        .take_while(|(_, character)| character.is_ascii_digit() || *character == '.')
        .last()
        .map_or(0, |(index, character)| index + character.len_utf8());
    let (number, suffix) = digits.split_at(number_end);
    if number.is_empty()
        || number.matches('.').count() > 1
        || !number.contains(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let value = number.parse::<f64>().ok()?;
    let multiplier = quantity_multiplier(suffix)?;
    let scaled = value * multiplier;
    scaled.is_finite().then_some(scaled)
}

/// Returns the base-unit multiplier of a Kubernetes quantity suffix.
fn quantity_multiplier(suffix: &str) -> Option<f64> {
    let multiplier = match suffix {
        "" => 1.0,
        "n" => 1e-9,
        "u" => 1e-6,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "Ki" => 1024.0,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "Ei" => 1024f64.powi(6),
        _ => {
            let exponent = suffix
                .strip_prefix('e')
                .or_else(|| suffix.strip_prefix('E'))?;
            let exponent = exponent.parse::<i32>().ok()?;
            10f64.powi(exponent)
        }
    };
    multiplier.is_finite().then_some(multiplier)
}

/// Largest base-unit magnitude whose integer part compares exactly in `f64`.
const QUANTITY_MAX_BASE: f64 = 9_007_199_254_740_992.0;
/// Largest number of decimal significant digits accepted for a quantity.
const QUANTITY_MAX_DIGITS: usize = 15;

/// Counts the significant decimal digits of a quantity's numeric part.
fn quantity_digits(raw: &str) -> usize {
    let digits = raw.strip_prefix('+').unwrap_or(raw);
    let mut count = 0;
    let mut leading = true;
    for character in digits.chars() {
        if character == '.' {
            continue;
        }
        if !character.is_ascii_digit() {
            break;
        }
        if leading && character == '0' {
            continue;
        }
        leading = false;
        count += 1;
    }
    count
}

/// Validates one positive Kubernetes resource quantity.
///
/// Values beyond `2^53` base units or with more than 15 significant decimal
/// digits are rejected: their ordering is no longer exact in `f64`, so the
/// request-versus-limit comparison could silently accept a wrong pair.
fn positive_quantity(name: &str, raw: &str) -> Result<f64, String> {
    let value = quantity_value(raw)
        .filter(|value| *value > 0.0)
        .ok_or_else(|| format!("{name} is not a positive Kubernetes resource quantity: {raw:?}"))?;
    if quantity_digits(raw) > QUANTITY_MAX_DIGITS || value > QUANTITY_MAX_BASE {
        return Err(format!(
            "{name} is outside the exactly comparable resource range (at most \
             {QUANTITY_MAX_DIGITS} significant digits and 2^53 base units): {raw:?}"
        ));
    }
    Ok(value)
}

/// Refuses a request that is larger than its own limit.
fn ensure_request_within_limit(
    request_name: &str,
    request: &str,
    limit_name: &str,
    limit: &str,
) -> Result<(), String> {
    let request_value = positive_quantity(request_name, request)?;
    let limit_value = positive_quantity(limit_name, limit)?;
    if request_value > limit_value {
        return Err(format!(
            "{request_name} ({request}) must not exceed {limit_name} ({limit})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("a quantity");
        assert!(
            (actual - expected).abs() < 1e-9,
            "{actual} differs from {expected}"
        );
    }

    #[test]
    fn resource_quantities_accept_kubernetes_units() {
        assert_close(quantity_value("5Gi"), 5.0 * 1024f64.powi(3));
        assert_close(quantity_value("1.5Gi"), 1.5 * 1024f64.powi(3));
        assert_close(quantity_value("512Mi"), 512.0 * 1024f64.powi(2));
        assert_close(quantity_value("250m"), 0.25);
        assert_close(quantity_value("2"), 2.0);
        assert_close(quantity_value("+2"), 2.0);
        assert_close(quantity_value("1e3"), 1000.0);
        assert_close(quantity_value("1E3"), 1000.0);
        assert_close(quantity_value("1.5e2"), 150.0);
    }

    #[test]
    fn resource_quantities_reject_malformed_or_non_positive_values() {
        for raw in [
            "", "-1", "2 GB", "2GB", "Gi", ".", "1..5", "1e", "e3", "2GiB",
        ] {
            assert_eq!(quantity_value(raw), None, "{raw:?}");
        }
        assert_eq!(quantity_value("0"), Some(0.0));
        assert!(positive_quantity("TEST", "0").is_err());
        assert!(positive_quantity("TEST", "0Mi").is_err());
        assert!(positive_quantity("TEST", "2GB").is_err());
        assert!(positive_quantity("TEST", "5Gi").is_ok());
    }

    #[test]
    fn a_worker_request_must_not_exceed_its_limit() {
        assert!(ensure_request_within_limit("REQ", "250m", "LIMIT", "2").is_ok());
        assert!(ensure_request_within_limit("REQ", "2", "LIMIT", "2").is_ok());
        let error = ensure_request_within_limit("REQ", "3", "LIMIT", "2").unwrap_err();
        assert!(error.contains("REQ") && error.contains("LIMIT"), "{error}");
        let error = ensure_request_within_limit("REQ", "2Gi", "LIMIT", "512Mi").unwrap_err();
        assert!(error.contains("2Gi"), "{error}");
    }

    #[test]
    fn resource_quantities_must_stay_within_the_exact_comparison_range() {
        for (name, raw) in [
            ("NEHA_WORKER_CPU_REQUEST", "9007199254740993"),
            ("NEHA_WORKER_CPU_LIMIT", "9007199254740992"),
            ("NEHA_WORKER_MEMORY_REQUEST", "1Ei"),
            ("NEHA_WORKER_MEMORY_LIMIT", "9007199254740993m"),
        ] {
            let error = positive_quantity(name, raw).unwrap_err();
            assert!(error.contains(name), "{error}");
            assert!(error.contains(raw), "{error}");
        }
        for raw in ["2", "250m", "1.5Gi", "128Mi", "1"] {
            assert!(positive_quantity("TEST", raw).is_ok(), "{raw}");
        }
        assert!(ensure_request_within_limit("REQ", "9007199254740993", "LIMIT", "2").is_err());
    }

    #[test]
    fn orphan_disconnect_seconds_must_be_a_positive_whole_number() {
        assert_eq!(
            positive_seconds(WORKER_ORPHAN_DISCONNECT_ENV, "1800").unwrap(),
            1800
        );
        assert_eq!(
            positive_seconds(WORKER_ORPHAN_DISCONNECT_ENV, " 900 ").unwrap(),
            900
        );
        for raw in ["", "0", "-1", "1.5", "abc", "18446744073709551616"] {
            let error = positive_seconds(WORKER_ORPHAN_DISCONNECT_ENV, raw).unwrap_err();
            assert!(error.contains(WORKER_ORPHAN_DISCONNECT_ENV), "{error}");
            assert!(error.contains(raw), "{error}");
        }
    }

    #[test]
    fn the_default_worker_resources_are_valid() {
        let config = Config::new("neha-workers", "token");
        assert_eq!(config.worker_storage_size(), "5Gi");
        assert_eq!(config.worker_cpu_request(), "250m");
        assert_eq!(config.worker_cpu_limit(), "2");
        assert_eq!(config.worker_memory_request(), "512Mi");
        assert_eq!(config.worker_memory_limit(), "2Gi");
        assert_eq!(config.worker_ephemeral_storage_limit(), "1Gi");
        for (name, value) in [
            ("NEHA_WORKER_STORAGE_SIZE", config.worker_storage_size()),
            ("NEHA_WORKER_CPU_REQUEST", config.worker_cpu_request()),
            ("NEHA_WORKER_CPU_LIMIT", config.worker_cpu_limit()),
            ("NEHA_WORKER_MEMORY_REQUEST", config.worker_memory_request()),
            ("NEHA_WORKER_MEMORY_LIMIT", config.worker_memory_limit()),
            (
                "NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT",
                config.worker_ephemeral_storage_limit(),
            ),
        ] {
            assert!(positive_quantity(name, value).is_ok(), "{name}={value}");
        }
        assert!(
            ensure_request_within_limit(
                "NEHA_WORKER_CPU_REQUEST",
                config.worker_cpu_request(),
                "NEHA_WORKER_CPU_LIMIT",
                config.worker_cpu_limit(),
            )
            .is_ok()
        );
        assert!(
            ensure_request_within_limit(
                "NEHA_WORKER_MEMORY_REQUEST",
                config.worker_memory_request(),
                "NEHA_WORKER_MEMORY_LIMIT",
                config.worker_memory_limit(),
            )
            .is_ok()
        );
    }

    #[test]
    fn a_supervisor_pod_address_must_be_reachable_and_non_unspecified() {
        for raw in ["10.0.0.5:8787", "[fd00::5]:8787"] {
            assert!(validate_pod_address(raw.parse().unwrap()).is_ok(), "{raw}");
        }
        for raw in [
            "0.0.0.0:8787",
            "[::]:8787",
            "[::ffff:0.0.0.0]:8787",
            "10.0.0.5:0",
        ] {
            assert!(validate_pod_address(raw.parse().unwrap()).is_err(), "{raw}");
        }
    }

    #[test]
    fn leader_defaults_are_off_with_documented_timing() {
        let config = Config::new("neha-workers", "token");
        assert!(!config.leader_election());
        assert_eq!(config.leader_namespace(), "neha-system");
        assert_eq!(config.leader_lease_ttl(), Duration::from_secs(15));
        assert_eq!(config.leader_renew_interval(), Duration::from_secs(3));
        assert_eq!(config.leader_watchdog(), Duration::from_secs(8));
        assert_eq!(config.leader_request_timeout(), Duration::from_secs(3));
        let address: SocketAddr = "10.0.0.5:8787".parse().unwrap();
        let config = config
            .with_leader_election("supervisor-0", address)
            .with_leader_request_timeout(Duration::from_millis(250));
        assert!(config.leader_election());
        assert_eq!(config.pod_id(), "supervisor-0");
        assert_eq!(config.pod_addr(), Some(address));
        assert_eq!(config.leader_request_timeout(), Duration::from_millis(250));
    }

    #[test]
    fn a_pod_id_must_form_a_leader_identity_prefix() {
        assert!(valid_pod_id("supervisor-0"));
        for bad in ["", "supervisor 0", "a@b", "supervisor\n"] {
            assert!(!valid_pod_id(bad), "{bad:?}");
        }
    }
}
