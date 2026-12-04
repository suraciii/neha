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
}

impl Config {
    /// Builds settings from the process environment.
    ///
    /// `NEHA_SUPERVISOR_TOKEN`, `NEHA_WORKER_IMAGE`, and `NEHA_SPACE_URL` are
    /// required. The namespace defaults to `neha-workers`. `NEHA_PUBLIC_HOST`
    /// supplies the deployment domain used to validate hosted public Hosts.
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
