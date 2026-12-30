//! Startup configuration for the Kubernetes Supervisor.

use std::net::SocketAddr;
use std::time::Duration;

use neha::cluster::admission::AdmissionConfig;
use neha::cluster::{WorkerImageAllowlist, validate_worker_image};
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
/// The environment variable that caps concurrently active Hosted Workers.
pub(crate) const MAX_ACTIVE_WORKERS_ENV: &str = "NEHA_MAX_ACTIVE_WORKERS";
/// The environment variable that caps queued Hosted Worker starts.
pub(crate) const MAX_QUEUE_SIZE_ENV: &str = "NEHA_MAX_QUEUE_SIZE";
/// The environment variable that names the Pod's own namespace.
pub(crate) const POD_NAMESPACE_ENV: &str = "POD_NAMESPACE";
/// The environment variable that configures an explicit HTTP(S) egress proxy
/// for Worker Pods.
pub(crate) const WORKER_EGRESS_PROXY_ENV: &str = "NEHA_WORKER_EGRESS_PROXY";
/// The environment variable that lists hosts exempted from the Worker proxy.
pub(crate) const WORKER_NO_PROXY_ENV: &str = "NEHA_WORKER_NO_PROXY";
/// The environment variable that names the trusted Worker binary image.
pub(crate) const WORKER_BIN_IMAGE_ENV: &str = "NEHA_WORKER_BIN_IMAGE";
/// The environment variable that selects how Workers receive their binary.
pub(crate) const WORKER_INJECT_MODE_ENV: &str = "NEHA_K8S_WORKER_INJECT_MODE";
/// The environment variable that lists operator-approved Worker image prefixes.
pub(crate) const WORKER_IMAGE_ALLOWLIST_ENV: &str = "NEHA_WORKER_IMAGE_ALLOWLIST";
/// The environment variable that keeps Karpenter from disrupting Workers.
pub(crate) const KARPENTER_PROTECT_ENV: &str = "NEHA_WORKER_KARPENTER_PROTECT";
/// The environment variable that holds a stopped Worker's node-local volume.
pub(crate) const LOCAL_STORAGE_HOLD_ENV: &str = "NEHA_WORKER_LOCAL_STORAGE_HOLD";
/// The environment variable that names the image used by Hold Pods.
pub(crate) const HOLD_IMAGE_ENV: &str = "NEHA_WORKER_HOLD_IMAGE";
/// The default image of a Hold Pod.
const DEFAULT_HOLD_IMAGE: &str = "registry.k8s.io/pause:3.10";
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

/// How Worker Pods receive the trusted Worker binary.
///
/// Injection is off by default so a deployment that sets nothing keeps the
/// single-image Worker contract. Every enabled mode runs the Worker binary
/// from a read-only `/opt/neha/bin`, never from the business image's own
/// executable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkerInjectMode {
    /// Run the business image's own Worker executable (the legacy contract).
    #[default]
    Off,
    /// Install the binary with an init container before the Worker starts.
    InitContainer,
    /// Mount the trusted image's `bin` as an OCI image volume, then install.
    ImageVolume,
}

/// A configured injection mode with the trusted image that carries the
/// Worker binary. An enabled mode cannot exist without an image.
#[derive(Clone, Debug)]
pub(crate) struct WorkerInjection {
    pub(crate) mode: WorkerInjectMode,
    pub(crate) image: String,
}

/// Settings required to serve the Supervisor protocol.
#[derive(Clone, Debug)]
pub struct Config {
    namespace: String,
    token: String,
    worker_image: String,
    cleanup_image: String,
    pub(crate) worker_injection: Option<WorkerInjection>,
    pub(crate) worker_image_allowlist: WorkerImageAllowlist,
    space_url: String,
    /// Validated explicit HTTP(S) proxy injected into Worker Pods.
    pub(crate) worker_egress_proxy: Option<String>,
    /// Extra hosts whose Worker proxy traffic bypasses the configured proxy.
    pub(crate) worker_no_proxy: Vec<String>,
    public_host: Option<String>,
    runtime_class: Option<String>,
    storage_class: Option<String>,
    bind: SocketAddr,
    max_inflight: usize,
    max_active_workers: Option<usize>,
    max_queue_size: Option<usize>,
    intent_window_seconds: u64,
    intent_preparation_budget: Duration,
    worker_storage_size: String,
    worker_cpu_request: String,
    worker_cpu_limit: String,
    worker_memory_request: String,
    worker_memory_limit: String,
    worker_ephemeral_storage_limit: String,
    worker_orphan_disconnect_seconds: Option<u64>,
    karpenter_protect: bool,
    local_storage_hold: bool,
    hold_image: String,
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
    /// `NEHA_MAX_ACTIVE_WORKERS` and `NEHA_MAX_QUEUE_SIZE` are optional
    /// positive whole numbers; absent or blank leaves them unset, and zero or
    /// a non-number refuses startup.
    /// `NEHA_WORKER_EGRESS_PROXY` and `NEHA_WORKER_NO_PROXY` are optional Worker
    /// proxy settings; blank means unset, and a malformed value refuses startup.
    /// `NEHA_WORKER_KARPENTER_PROTECT` and `NEHA_WORKER_LOCAL_STORAGE_HOLD` are
    /// optional booleans that default off. `NEHA_WORKER_HOLD_IMAGE` is an
    /// optional image used by Hold Pods and defaults to
    /// `registry.k8s.io/pause:3.10`.
    /// `NEHA_K8S_WORKER_INJECT_MODE` selects Worker binary injection and
    /// defaults to `off`; the other two modes require
    /// `NEHA_WORKER_BIN_IMAGE`, the trusted image holding the Worker binary.
    /// `NEHA_WORKER_IMAGE_ALLOWLIST` is a comma-separated list of image
    /// prefixes that may override `NEHA_WORKER_IMAGE`; empty allows only the
    /// configured default.
    pub fn from_env() -> Result<Self, String> {
        let token = required("NEHA_SUPERVISOR_TOKEN")?;
        let worker_image = required("NEHA_WORKER_IMAGE")?;
        let worker_inject_mode = optional(WORKER_INJECT_MODE_ENV)?;
        let worker_bin_image = optional(WORKER_BIN_IMAGE_ENV)?;
        let worker_injection =
            parse_worker_injection(worker_inject_mode.as_deref(), worker_bin_image.as_deref())?;
        let worker_image_allowlist = optional(WORKER_IMAGE_ALLOWLIST_ENV)?
            .map(|raw| raw.parse::<WorkerImageAllowlist>())
            .transpose()
            .map_err(|error| format!("{WORKER_IMAGE_ALLOWLIST_ENV}: {error}"))?
            .unwrap_or_default();
        let space_url = required("NEHA_SPACE_URL")?;
        let parsed =
            Url::parse(&space_url).map_err(|_| "NEHA_SPACE_URL is not a URL".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("NEHA_SPACE_URL must be an HTTP(S) URL".to_owned());
        }
        let public_host = optional("NEHA_PUBLIC_HOST")?;
        let worker_egress_proxy = env_worker_egress_proxy()?;
        let worker_no_proxy = env_worker_no_proxy()?;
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
        let max_active_workers = env_optional_positive_usize(MAX_ACTIVE_WORKERS_ENV)?;
        let max_queue_size = env_optional_positive_usize(MAX_QUEUE_SIZE_ENV)?;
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
        let karpenter_protect = env_bool(KARPENTER_PROTECT_ENV, false)?;
        let local_storage_hold = env_bool(LOCAL_STORAGE_HOLD_ENV, false)?;
        let hold_image = optional(HOLD_IMAGE_ENV)?.unwrap_or_else(|| DEFAULT_HOLD_IMAGE.to_owned());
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
            worker_injection,
            worker_image_allowlist,
            space_url,
            worker_egress_proxy,
            worker_no_proxy,
            public_host,
            runtime_class: optional("NEHA_WORKER_RUNTIME_CLASS")?,
            storage_class: optional("NEHA_WORKER_STORAGE_CLASS")?,
            bind,
            max_inflight,
            max_active_workers,
            max_queue_size,
            intent_window_seconds,
            intent_preparation_budget: Duration::from_secs(INTENT_PREPARATION_BUDGET_SECS),
            worker_storage_size,
            worker_cpu_request,
            worker_cpu_limit,
            worker_memory_request,
            worker_memory_limit,
            worker_ephemeral_storage_limit,
            worker_orphan_disconnect_seconds,
            karpenter_protect,
            local_storage_hold,
            hold_image,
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
            worker_injection: None,
            worker_image_allowlist: WorkerImageAllowlist::default(),
            space_url: "http://neha-gateway.neha-system.svc.cluster.local".to_owned(),
            worker_egress_proxy: None,
            worker_no_proxy: Vec::new(),
            public_host: None,
            runtime_class: None,
            storage_class: None,
            bind: "127.0.0.1:0"
                .parse()
                .expect("loopback with port zero parses"),
            max_inflight: 64,
            max_active_workers: None,
            max_queue_size: None,
            intent_window_seconds: 60,
            intent_preparation_budget: Duration::from_secs(INTENT_PREPARATION_BUDGET_SECS),
            worker_storage_size: DEFAULT_WORKER_STORAGE_SIZE.to_owned(),
            worker_cpu_request: DEFAULT_WORKER_CPU_REQUEST.to_owned(),
            worker_cpu_limit: DEFAULT_WORKER_CPU_LIMIT.to_owned(),
            worker_memory_request: DEFAULT_WORKER_MEMORY_REQUEST.to_owned(),
            worker_memory_limit: DEFAULT_WORKER_MEMORY_LIMIT.to_owned(),
            worker_ephemeral_storage_limit: DEFAULT_WORKER_EPHEMERAL_STORAGE_LIMIT.to_owned(),
            worker_orphan_disconnect_seconds: None,
            karpenter_protect: false,
            local_storage_hold: false,
            hold_image: DEFAULT_HOLD_IMAGE.to_owned(),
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

    /// Returns the validated explicit HTTP(S) egress proxy injected into
    /// Workers, when one is configured.
    #[must_use]
    pub fn worker_egress_proxy(&self) -> Option<&str> {
        self.worker_egress_proxy.as_deref()
    }

    /// Returns the extra hosts whose Worker proxy traffic bypasses the proxy.
    #[must_use]
    pub fn worker_no_proxy(&self) -> &[String] {
        &self.worker_no_proxy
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

    /// Returns the configured active Hosted Worker limit.
    ///
    /// `None` follows the cluster's scheduling capacity instead of a fixed
    /// Supervisor cap.
    #[must_use]
    pub fn max_active_workers(&self) -> Option<usize> {
        self.max_active_workers
    }

    /// Returns the configured Hosted Worker queue size, when set explicitly.
    ///
    /// Without an explicit value, the admission queue defaults to twice
    /// [`Self::max_active_workers`] with a floor of 16.
    #[must_use]
    pub fn max_queue_size(&self) -> Option<usize> {
        self.max_queue_size
    }

    /// Returns the admission configuration this Supervisor starts with.
    pub(crate) fn admission_config(&self) -> AdmissionConfig {
        let mut admission = AdmissionConfig::new(self.max_active_workers);
        if let Some(max_queue) = self.max_queue_size {
            admission.max_queue = max_queue;
        }
        admission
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

    /// Returns whether Karpenter must not voluntarily disrupt Workers and
    /// archive uploads.
    #[must_use]
    pub(crate) fn karpenter_protect(&self) -> bool {
        self.karpenter_protect
    }

    /// Returns whether a stopped Worker keeps a Hold Pod on its node-local
    /// volume's node.
    #[must_use]
    pub(crate) fn local_storage_hold(&self) -> bool {
        self.local_storage_hold
    }

    /// Returns the image used by Hold Pods.
    #[must_use]
    pub(crate) fn hold_image(&self) -> &str {
        &self.hold_image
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

    /// Sets the active Hosted Worker limit for embedded tests.
    #[must_use]
    pub fn with_max_active(mut self, max_active: usize) -> Self {
        self.max_active_workers = Some(max_active);
        self
    }

    /// Sets the Hosted Worker queue size for embedded tests.
    #[must_use]
    pub fn with_max_queue(mut self, max_queue: usize) -> Self {
        self.max_queue_size = Some(max_queue);
        self
    }

    /// Sets the default Worker image.
    #[must_use]
    pub fn with_worker_image(mut self, image: impl Into<String>) -> Self {
        self.worker_image = image.into();
        self.cleanup_image = self.worker_image.clone();
        self
    }

    /// Enables Worker binary injection with its trusted image for embedded tests.
    #[must_use]
    pub fn with_worker_injection(
        mut self,
        mode: WorkerInjectMode,
        worker_bin_image: impl Into<String>,
    ) -> Self {
        self.worker_injection = match mode {
            WorkerInjectMode::Off => None,
            mode => Some(WorkerInjection {
                mode,
                image: worker_bin_image.into(),
            }),
        };
        self
    }

    /// Sets the Worker image allowlist for embedded tests.
    #[must_use]
    pub fn with_worker_image_allowlist(mut self, allowlist: WorkerImageAllowlist) -> Self {
        self.worker_image_allowlist = allowlist;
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

    /// Sets the egress proxy injected into Worker Pods for embedded tests.
    #[must_use]
    pub fn with_worker_egress_proxy(mut self, proxy: impl Into<String>) -> Self {
        self.worker_egress_proxy = Some(proxy.into());
        self
    }

    /// Sets the extra proxy-bypass hosts for embedded tests.
    #[must_use]
    pub fn with_worker_no_proxy<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.worker_no_proxy = entries.into_iter().map(Into::into).collect();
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

    /// Enables or disables Karpenter protection for Workers and archive Jobs.
    #[must_use]
    pub fn with_karpenter_protect(mut self, enabled: bool) -> Self {
        self.karpenter_protect = enabled;
        self
    }

    /// Enables or disables node-local storage Hold Pods.
    #[must_use]
    pub fn with_local_storage_hold(mut self, enabled: bool) -> Self {
        self.local_storage_hold = enabled;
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

/// Parses Worker binary injection from the optional environment values.
///
/// A missing or `off` mode means no injection. Any other mode requires a
/// valid trusted image, so an enabled mode without an image is unrepresentable.
fn parse_worker_injection(
    mode: Option<&str>,
    worker_bin_image: Option<&str>,
) -> Result<Option<WorkerInjection>, String> {
    let mode = match mode {
        None | Some("" | "off") => WorkerInjectMode::Off,
        Some("init-container") => WorkerInjectMode::InitContainer,
        Some("image-volume") => WorkerInjectMode::ImageVolume,
        Some(other) => {
            return Err(format!(
                "{WORKER_INJECT_MODE_ENV} must be off, init-container, or image-volume, not {other:?}"
            ));
        }
    };
    if let Some(image) = worker_bin_image {
        validate_worker_image(Some(image))
            .map_err(|error| format!("{WORKER_BIN_IMAGE_ENV}: {error}"))?;
    }
    match (mode, worker_bin_image) {
        (WorkerInjectMode::Off, _) => Ok(None),
        (_, Some(image)) => Ok(Some(WorkerInjection {
            mode,
            image: image.to_owned(),
        })),
        (_, None) => Err(format!(
            "{WORKER_BIN_IMAGE_ENV} is required when {WORKER_INJECT_MODE_ENV} is enabled"
        )),
    }
}

/// Reads one optional positive whole-number environment variable.
fn env_optional_positive_usize(name: &str) -> Result<Option<usize>, String> {
    optional_positive_usize(name, std::env::var(name))
}

fn optional_positive_usize(
    name: &str,
    value: Result<String, std::env::VarError>,
) -> Result<Option<usize>, String> {
    match value {
        Ok(raw) if raw.trim().is_empty() => Ok(None),
        Ok(raw) => parse_positive_usize(name, &raw).map(Some),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    }
}

/// Parses one positive whole number, refusing zero and non-numbers.
fn parse_positive_usize(name: &str, raw: &str) -> Result<usize, String> {
    raw.trim()
        .parse::<usize>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{name} must be a positive whole number, not {raw:?}"))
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

/// Reads `NEHA_WORKER_EGRESS_PROXY`, treating empty or blank as unset.
fn env_worker_egress_proxy() -> Result<Option<String>, String> {
    match std::env::var(WORKER_EGRESS_PROXY_ENV) {
        Ok(raw) => parse_worker_egress_proxy(&raw),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("{WORKER_EGRESS_PROXY_ENV} is not UTF-8"))
        }
    }
}

/// Parses and validates the optional Worker egress proxy URL.
///
/// The proxy is an explicit HTTP(S) URL with a host and optional port. It
/// carries no credentials, path, query, or fragment: the value is written in
/// plain text into Worker Pod specs, and a proxy URL with a path would silently
/// change how clients address it.
fn parse_worker_egress_proxy(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('\\') {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not contain a backslash"
        ));
    }
    if trimmed
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not contain whitespace or control characters"
        ));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must be an http:// or https:// URL"
        ));
    };
    if !matches!(scheme, "http" | "https") {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must be an http:// or https:// URL"
        ));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.is_empty() {
        return Err(format!("{WORKER_EGRESS_PROXY_ENV} must include a host"));
    }
    if authority.contains('@') {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not include userinfo"
        ));
    }
    if authority.ends_with(':') {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not have an empty port"
        ));
    }
    if !tail.is_empty() && tail != "/" {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not include a path, query, or fragment"
        ));
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| format!("{WORKER_EGRESS_PROXY_ENV} is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must be an http:// or https:// URL"
        ));
    }
    if parsed.host().is_none() || parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!("{WORKER_EGRESS_PROXY_ENV} must include a host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not include userinfo"
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!(
            "{WORKER_EGRESS_PROXY_ENV} must not include a query or fragment"
        ));
    }
    if parsed.path() != "/" {
        return Err(format!("{WORKER_EGRESS_PROXY_ENV} must not include a path"));
    }
    Ok(Some(parsed.to_string()))
}

/// Reads `NEHA_WORKER_NO_PROXY`, treating empty or blank as no entries.
fn env_worker_no_proxy() -> Result<Vec<String>, String> {
    match std::env::var(WORKER_NO_PROXY_ENV) {
        Ok(raw) => parse_worker_no_proxy(&raw),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("{WORKER_NO_PROXY_ENV} is not UTF-8"))
        }
    }
}

/// Parses the comma-separated proxy-bypass list, ignoring empty entries.
fn parse_worker_no_proxy(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for entry in trimmed.split(',') {
        if entry.is_empty() {
            continue;
        }
        if entry
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(format!(
                "{WORKER_NO_PROXY_ENV} entry {entry:?} must not contain whitespace or control characters"
            ));
        }
        entries.push(entry.to_owned());
    }
    Ok(entries)
}

/// Parses one Kubernetes resource quantity into nanounits (10^-9 base units).
///
/// The shared contract with the cluster audit keeps every value as an exact
/// integer in `u128`: decimal suffixes and scientific exponents shift decimal
/// places, binary suffixes multiply by `1024^k`, and nothing is rounded. A
/// value with a non-zero digit finer than `10^-9` base units is rejected rather
/// than truncated, and every value must fit in `0..=(i64::MAX * 10^9)`
/// nanounits, matching Kubernetes `resource.Quantity`'s int64 base-unit range.
/// Zero parses; callers that need a positive quantity reject it.
#[cfg(test)]
pub(crate) fn quantity_value(raw: &str) -> Option<u128> {
    parse_quantity(raw).ok()
}

/// Why a quantity could not be parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuantityError {
    /// The text is not a Kubernetes quantity at all.
    Invalid,
    /// A non-zero value needs a finer unit than `10^-9` base units.
    Precision,
    /// The value is outside the shared exact range or overflows `u128`.
    Overflow,
}

/// Largest quantity, in nanounits, accepted by the shared exact contract.
const QUANTITY_MAX_NANOS: u128 = (i64::MAX as u128) * 1_000_000_000;

/// Returns `10^exponent` when it fits in `u128`.
fn power_of_ten(exponent: u64) -> Option<u128> {
    let mut value = 1_u128;
    for _ in 0..exponent {
        value = value.checked_mul(10)?;
    }
    Some(value)
}

/// Parses one Kubernetes resource quantity into nanounits (10^-9 base units).
fn parse_quantity(raw: &str) -> Result<u128, QuantityError> {
    let text = raw.trim();
    let digits = text.strip_prefix('+').unwrap_or(text);
    let mut mantissa = 0_u128;
    let mut trailing_zeros = 0_i64;
    let mut fraction_digits = 0_i64;
    let mut seen_dot = false;
    let mut seen_digit = false;
    let mut index = 0_usize;
    let bytes = digits.as_bytes();
    while index < bytes.len() {
        match bytes[index] {
            digit @ b'0'..=b'9' => {
                seen_digit = true;
                let value = u128::from(digit - b'0');
                if value == 0 {
                    if mantissa != 0 {
                        trailing_zeros = trailing_zeros
                            .checked_add(1)
                            .ok_or(QuantityError::Overflow)?;
                    }
                } else {
                    // Zeros that a later digit closes stay part of the
                    // mantissa; zeros at the end are folded into the decimal
                    // shift so long trailing runs do not overflow `u128`.
                    for _ in 0..trailing_zeros {
                        mantissa = mantissa.checked_mul(10).ok_or(QuantityError::Overflow)?;
                    }
                    trailing_zeros = 0;
                    mantissa = mantissa
                        .checked_mul(10)
                        .and_then(|current| current.checked_add(value))
                        .ok_or(QuantityError::Overflow)?;
                }
                if seen_dot {
                    fraction_digits = fraction_digits
                        .checked_add(1)
                        .ok_or(QuantityError::Overflow)?;
                }
                index += 1;
            }
            b'.' if !seen_dot => {
                seen_dot = true;
                index += 1;
            }
            _ => break,
        }
    }
    if !seen_digit {
        return Err(QuantityError::Invalid);
    }
    let suffix = &digits[index..];
    let (suffix_exponent, binary): (i64, u128) = match suffix {
        "" => (0, 1),
        "n" => (-9, 1),
        "u" => (-6, 1),
        "m" => (-3, 1),
        "k" => (3, 1),
        "M" => (6, 1),
        "G" => (9, 1),
        "T" => (12, 1),
        "P" => (15, 1),
        "E" => (18, 1),
        "Ki" => (0, 1024),
        "Mi" => (0, 1024_u128.pow(2)),
        "Gi" => (0, 1024_u128.pow(3)),
        "Ti" => (0, 1024_u128.pow(4)),
        "Pi" => (0, 1024_u128.pow(5)),
        "Ei" => (0, 1024_u128.pow(6)),
        other => {
            let exponent = other
                .strip_prefix('e')
                .or_else(|| other.strip_prefix('E'))
                .ok_or(QuantityError::Invalid)?;
            let exponent = exponent
                .parse::<i32>()
                .map_err(|_| QuantityError::Invalid)?;
            (i64::from(exponent), 1)
        }
    };
    if mantissa == 0 {
        return Ok(0);
    }
    // nanos = mantissa * binary * 10^scale
    let scale = 9_i64
        .checked_add(suffix_exponent)
        .and_then(|value| value.checked_sub(fraction_digits))
        .and_then(|value| value.checked_add(trailing_zeros))
        .ok_or(QuantityError::Overflow)?;
    let product = mantissa
        .checked_mul(binary)
        .ok_or(QuantityError::Overflow)?;
    let nanos = if scale >= 0 {
        let factor = power_of_ten(scale.unsigned_abs()).ok_or(QuantityError::Overflow)?;
        product.checked_mul(factor).ok_or(QuantityError::Overflow)?
    } else {
        let divisor = power_of_ten(scale.unsigned_abs()).ok_or(QuantityError::Precision)?;
        if product % divisor != 0 {
            return Err(QuantityError::Precision);
        }
        product / divisor
    };
    if nanos > QUANTITY_MAX_NANOS {
        return Err(QuantityError::Overflow);
    }
    Ok(nanos)
}

/// Validates one positive Kubernetes resource quantity.
fn positive_quantity(name: &str, raw: &str) -> Result<u128, String> {
    match parse_quantity(raw) {
        Ok(value) if value > 0 => Ok(value),
        Ok(_) | Err(QuantityError::Invalid) => Err(format!(
            "{name} is not a positive Kubernetes resource quantity: {raw:?}"
        )),
        Err(QuantityError::Precision) => Err(format!(
            "{name} has a non-zero value finer than 10^-9 base units: {raw:?}"
        )),
        Err(QuantityError::Overflow) => Err(format!(
            "{name} is outside the shared exact resource range (at most i64::MAX base units in 10^-9 steps): {raw:?}"
        )),
    }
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

    #[test]
    fn resource_quantities_accept_kubernetes_units() {
        let nanos = |raw: &str| quantity_value(raw).unwrap_or_else(|| panic!("{raw:?}"));
        assert_eq!(nanos("5Gi"), 5 * 1024_u128.pow(3) * 1_000_000_000);
        assert_eq!(nanos("1.5Gi"), 15 * 1024_u128.pow(3) * 100_000_000);
        assert_eq!(nanos("512Mi"), 512 * 1024_u128.pow(2) * 1_000_000_000);
        assert_eq!(nanos("250m"), 250_000_000);
        assert_eq!(nanos("2"), 2_000_000_000);
        assert_eq!(nanos("+2"), 2_000_000_000);
        assert_eq!(nanos("1e3"), 1_000_000_000_000);
        assert_eq!(nanos("1E3"), 1_000_000_000_000);
        assert_eq!(nanos("1.5e2"), 150_000_000_000);
        assert_eq!(nanos("1e+3"), 1_000_000_000_000);
        assert_eq!(nanos("1e-9"), 1);
        assert_eq!(nanos("1n"), 1);
        assert_eq!(nanos("1u"), 1_000);
        assert_eq!(nanos(".5"), 500_000_000);
        assert_eq!(nanos("1."), 1_000_000_000);
        assert_eq!(
            nanos("1.000000000000000000000000000000000000000000"),
            1_000_000_000
        );
        assert_eq!(
            nanos("10000000000000000000000000000000000000000e-40"),
            1_000_000_000
        );
    }

    #[test]
    fn resource_quantities_reject_malformed_or_non_positive_values() {
        for raw in [
            "",
            "-1",
            "2 GB",
            "2GB",
            "Gi",
            ".",
            "1..5",
            "1e",
            "1e+",
            "e3",
            "2GiB",
            "+",
            "1ki",
            "1K",
            "1N",
            "1e2147483648",
        ] {
            assert_eq!(quantity_value(raw), None, "{raw:?}");
        }
        for raw in ["0", "0n", "0.0n", "0.0000000000", "0e30"] {
            assert_eq!(quantity_value(raw), Some(0), "{raw:?}");
            assert!(positive_quantity("TEST", raw).is_err(), "{raw}");
        }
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
    fn resource_quantities_follow_the_shared_exact_nanounit_contract() {
        // Binary floating point cannot compare 700m with 0.7 exactly; exact
        // nanounits compare the true decimals.
        assert_eq!(quantity_value("700m"), quantity_value("0.7"));
        assert_eq!(quantity_value("1400m"), quantity_value("1.4"));
        assert!(quantity_value("250m") <= quantity_value("0.25"));
        assert_eq!(quantity_value("250m"), Some(250_000_000));
        assert_eq!(quantity_value("0.25"), Some(250_000_000));
        assert_eq!(quantity_value("700m"), Some(700_000_000));
        assert!(ensure_request_within_limit("REQ", "700m", "LIMIT", "0.7").is_ok());
        assert!(ensure_request_within_limit("REQ", "1400m", "LIMIT", "1.4").is_ok());
        assert!(ensure_request_within_limit("REQ", "250m", "LIMIT", "0.25").is_ok());
        assert!(quantity_value("701m").unwrap() > quantity_value("0.7").unwrap());
        let error = ensure_request_within_limit("REQ", "701m", "LIMIT", "0.7").unwrap_err();
        assert!(error.contains("REQ") && error.contains("LIMIT"), "{error}");

        // The shared upper bound is (2^63 - 1) base units in 10^-9 steps:
        // 1Ei fits, while 8Ei exceeds int64 base units by exactly one.
        assert_eq!(quantity_value("1Ei"), Some((1_u128 << 60) * 1_000_000_000));
        assert_eq!(
            quantity_value("9223372036854775807"),
            Some((i64::MAX as u128) * 1_000_000_000)
        );
        for raw in [
            "0.5n",
            "1.5n",
            "0.1n",
            "1e-10",
            "0.0000000001",
            "8Ei",
            "1000Ei",
            "1e30",
            "9223372036854775807.1",
            "9223372036854775808",
            "9223372036854775807.0000000001",
            "1e2147483647",
            "1e-2147483648",
        ] {
            assert_eq!(quantity_value(raw), None, "{raw:?}");
            let error = positive_quantity("TEST", raw).unwrap_err();
            assert!(error.contains("TEST") && error.contains(raw), "{error}");
        }
        for raw in [
            "2",
            "250m",
            "1.5Gi",
            "128Mi",
            "1",
            "700m",
            "0.7",
            "1400m",
            "1.4",
            "1Ei",
            "1n",
            "1u",
            "0.5u",
            "1Ki",
            "1Mi",
            "1Gi",
            "1Ti",
            "1Pi",
            "9007199254740992",
            "9223372036854775807",
            "9223372036854775807.000000000",
            "9007199254740993",
        ] {
            assert!(positive_quantity("TEST", raw).is_ok(), "{raw}");
        }
        assert!(
            ensure_request_within_limit(
                "REQ",
                "9223372036854775807",
                "LIMIT",
                "9223372036854775806"
            )
            .is_err()
        );
    }

    #[test]
    fn worker_egress_proxy_is_optional_and_strictly_an_http_proxy_url() {
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(parse_worker_egress_proxy(blank).unwrap(), None, "{blank:?}");
        }
        for (raw, stored) in [
            ("http://proxy:3128", "http://proxy:3128/"),
            ("https://proxy.example.com", "https://proxy.example.com/"),
            (" http://127.0.0.1:8080 ", "http://127.0.0.1:8080/"),
            ("http://[::1]:3128", "http://[::1]:3128/"),
            ("http://[::1]", "http://[::1]/"),
            ("http://proxy/", "http://proxy/"),
            ("http://proxy:3128/", "http://proxy:3128/"),
        ] {
            assert_eq!(
                parse_worker_egress_proxy(raw).unwrap().as_deref(),
                Some(stored),
                "{raw:?}"
            );
        }
        for raw in [
            "proxy:3128",
            "http:proxy",
            "ftp://proxy:3128",
            "socks5://proxy:1080",
            "HTTP://proxy:3128",
            "http://user:pass@proxy:3128",
            "http://user:pass@proxy",
            "http://user@proxy:3128",
            "http://@proxy:3128",
            "http://proxy:3128/path",
            "http://proxy:3128//",
            "http://proxy/path/..",
            "http://proxy:3128\\path",
            "http://proxy:3128\\",
            "http://proxy:3128\\\\",
            "http://proxy\\path",
            "http://proxy:3128?q=1",
            "http://proxy:3128?x",
            "http://proxy:3128/?",
            "http://proxy:3128#frag",
            "http://proxy:3128/#",
            "http://",
            "http:///path",
            "http://:3128",
            "http://proxy:",
            "http://proxy:3128:",
            "http://[::1]:",
            "http://proxy:notaport",
            "http://proxy:abc",
            "http://pro\nxy:3128",
            "http://proxy:3128\x00",
        ] {
            let error = parse_worker_egress_proxy(raw).unwrap_err();
            assert!(error.contains(WORKER_EGRESS_PROXY_ENV), "{raw:?}: {error}");
        }
    }

    #[test]
    fn worker_no_proxy_parses_comma_separated_entries() {
        for blank in ["", "   ", "\t\n"] {
            assert!(
                parse_worker_no_proxy(blank).unwrap().is_empty(),
                "{blank:?}"
            );
        }
        assert!(parse_worker_no_proxy(",,,").unwrap().is_empty());
        assert_eq!(
            parse_worker_no_proxy("localhost,127.0.0.1,::1").unwrap(),
            [
                "localhost".to_owned(),
                "127.0.0.1".to_owned(),
                "::1".to_owned()
            ]
        );
        assert_eq!(
            parse_worker_no_proxy(" ,a,,b, ").unwrap(),
            ["a".to_owned(), "b".to_owned()]
        );
        assert_eq!(
            parse_worker_no_proxy("corp.example.com,gateway:3128").unwrap(),
            ["corp.example.com".to_owned(), "gateway:3128".to_owned()]
        );
        for raw in ["a, b", "a, ,b", "a\t,b", "a\nb", "a\x00b"] {
            let error = parse_worker_no_proxy(raw).unwrap_err();
            assert!(error.contains(WORKER_NO_PROXY_ENV), "{raw:?}: {error}");
        }
    }

    #[test]
    fn worker_proxy_configuration_defaults_to_off_and_is_settable_for_embedded_tests() {
        let config = Config::new("neha-workers", "token");
        assert_eq!(config.worker_egress_proxy(), None);
        assert!(config.worker_no_proxy().is_empty());
        let config = config
            .with_worker_egress_proxy("http://proxy:3128")
            .with_worker_no_proxy(["corp.example.com", "10.0.0.0/8"]);
        assert_eq!(config.worker_egress_proxy(), Some("http://proxy:3128"));
        assert_eq!(
            config.worker_no_proxy(),
            ["corp.example.com".to_owned(), "10.0.0.0/8".to_owned()]
        );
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

    #[test]
    fn capacity_limits_are_optional_positive_whole_numbers() {
        assert_eq!(
            parse_positive_usize(MAX_ACTIVE_WORKERS_ENV, "1").unwrap(),
            1
        );
        assert_eq!(
            parse_positive_usize(MAX_QUEUE_SIZE_ENV, " 16 ").unwrap(),
            16
        );
        let max = usize::MAX.to_string();
        assert_eq!(
            parse_positive_usize(MAX_QUEUE_SIZE_ENV, &max).unwrap(),
            usize::MAX
        );
        for raw in ["", "0", "00", "-1", "1.5", "abc", "18446744073709551616"] {
            let error = parse_positive_usize(MAX_ACTIVE_WORKERS_ENV, raw).unwrap_err();
            assert!(error.contains(MAX_ACTIVE_WORKERS_ENV), "{raw:?}: {error}");
            assert!(error.contains(raw), "{raw:?}: {error}");
        }
        // An absent environment variable leaves the default unlimited.
        assert_eq!(
            env_optional_positive_usize("NEHA_TEST_SUPERVISOR_ABSENT_CAPACITY_LIMIT")
                .expect("an absent variable is optional"),
            None
        );
        for name in [MAX_ACTIVE_WORKERS_ENV, MAX_QUEUE_SIZE_ENV] {
            for blank in ["", "  "] {
                assert_eq!(
                    optional_positive_usize(name, Ok(blank.to_owned()))
                        .expect("a blank variable is optional"),
                    None,
                    "{name} blank means unset"
                );
            }
            assert_eq!(
                optional_positive_usize(name, Ok(" 3 ".to_owned())).unwrap(),
                Some(3)
            );
            assert!(optional_positive_usize(name, Ok("0".to_owned())).is_err());
            assert_eq!(
                optional_positive_usize(name, Err(std::env::VarError::NotPresent)).unwrap(),
                None
            );
            assert!(
                optional_positive_usize(
                    name,
                    Err(std::env::VarError::NotUnicode(std::ffi::OsString::from(
                        "secret-\u{fffd}"
                    )))
                )
                .is_err()
            );
        }
    }

    #[test]
    fn admission_defaults_to_the_cluster_and_honours_explicit_limits() {
        let config = Config::new("neha-workers", "token");
        assert_eq!(config.max_active_workers(), None);
        assert_eq!(config.max_queue_size(), None);
        let admission = config.admission_config();
        assert_eq!(admission.max_active, None);
        assert_eq!(admission.max_queue, 0);

        let admission = Config::new("neha-workers", "token")
            .with_max_active(3)
            .admission_config();
        assert_eq!(admission.max_active, Some(3));
        assert_eq!(admission.max_queue, 16);

        let admission = Config::new("neha-workers", "token")
            .with_max_active(10)
            .admission_config();
        assert_eq!(admission.max_active, Some(10));
        assert_eq!(admission.max_queue, 20);

        let admission = Config::new("neha-workers", "token")
            .with_max_active(2)
            .with_max_queue(1)
            .admission_config();
        assert_eq!(admission.max_active, Some(2));
        assert_eq!(admission.max_queue, 1);
    }

    #[test]
    fn worker_injection_parses_optional_values_and_requires_a_trusted_image() {
        assert!(parse_worker_injection(None, None).unwrap().is_none());
        assert!(parse_worker_injection(Some("off"), None).unwrap().is_none());
        for (mode, expected) in [
            ("init-container", WorkerInjectMode::InitContainer),
            ("image-volume", WorkerInjectMode::ImageVolume),
        ] {
            let injection =
                parse_worker_injection(Some(mode), Some("neha-worker-bin:test")).unwrap();
            let injection = injection.expect("an enabled mode carries an image");
            assert_eq!(injection.mode, expected);
            assert_eq!(injection.image, "neha-worker-bin:test");
            let error = parse_worker_injection(Some(mode), None).unwrap_err();
            assert!(error.contains(WORKER_BIN_IMAGE_ENV), "{error}");
        }
        let error = parse_worker_injection(Some("on"), None).unwrap_err();
        assert!(error.contains(WORKER_INJECT_MODE_ENV), "{error}");
        let error =
            parse_worker_injection(Some("init-container"), Some("not an image")).unwrap_err();
        assert!(error.contains(WORKER_BIN_IMAGE_ENV), "{error}");
    }
}
