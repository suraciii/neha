//! Startup settings for the Docker Supervisor (Local and Standalone modes).
//!
//! Every value has a default that works out of the box for its runtime mode.
//! The command line overrides a default; [`Config::validate`] refuses illegal
//! combinations before any socket is bound.

use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};

use neha::cluster::WorkerImageAllowlist;
use neha::cluster::admission::AdmissionConfig;

/// The Docker API version used for per-Computer and shared named-volume modes.
///
/// Named-volume `VolumeOptions.Subpath` mounts require Docker Engine 26.0
/// (API 1.45), and Local mode keeps the same floor so behavior never shifts
/// silently across engines.
pub const API_VERSION: &str = "v1.45";

/// The oldest Docker API version prefix used for Standalone host bind-mount mode
/// on Docker 24/25 daemons before dynamic version negotiation raises it.
pub const BIND_API_VERSION: &str = "v1.43";

/// The oldest Docker API version accepted for Local and shared-volume modes.
pub const MINIMUM_API_VERSION: (u32, u32) = (1, 45);

/// The oldest Docker API version accepted for Standalone host bind-mount mode.
pub const MINIMUM_BIND_API_VERSION: (u32, u32) = (1, 43);

/// The preferred Docker API version when the daemon supports it.
///
/// Negotiation stays within `[max(mode_minimum, daemon.MinAPIVersion), daemon.ApiVersion]`
/// so older Docker 24/25 host-bind engines keep working while Docker 29+
/// (`MinAPIVersion >= 1.44`) automatically negotiates an accepted version.
pub const PREFERRED_API_VERSION: (u32, u32) = (1, 45);

/// The port the control API listens on by default.
pub const DEFAULT_PORT: u16 = 8787;

/// The port the Local bridge proxy listens on by default.
pub const DEFAULT_BRIDGE_PORT: u16 = 8790;

/// The prefix of the named volume that holds one Local Computer's Workspace.
pub const DEFAULT_VOLUME_PREFIX: &str = "neha-local-ws";

/// The Linux bridge network that holds Local Workers.
pub const DEFAULT_NETWORK: &str = "neha-local-workers";

/// The Worker image a Standalone Supervisor uses when neither the environment
/// nor the Space names one.
pub const DEFAULT_STANDALONE_IMAGE: &str = "neha-worker:dev";

/// The Space URL a Standalone Worker dials when `NEHA_SPACE_URL` is unset.
pub const DEFAULT_SPACE_URL: &str = "http://localhost";

/// The Docker network a Standalone Worker joins under `restricted` egress.
pub const DEFAULT_INTERNAL_NETWORK: &str = "neha-internal";

/// The Docker network a Standalone Worker joins under `auto` or `open` egress.
pub const DEFAULT_PUBLIC_NETWORK: &str = "neha-workers";

/// The container mount point for single-Space Workspaces in Standalone mode.
pub const DEFAULT_WORKSPACES_DIR: &str = "/workspaces";

/// The container mount point for hosted multi-Space Workspaces in Standalone mode.
pub const DEFAULT_SPACES_DIR: &str = "/spaces";

/// The Worker image a Local Supervisor pulls when the Space names none.
#[must_use]
pub fn default_image() -> String {
    format!("ghcr.io/suraciii/neha-worker:{}", env!("CARGO_PKG_VERSION"))
}

/// The fewest active Workers Standalone mode estimates when memory is tight
/// or the host memory cannot be read.
pub const MIN_ESTIMATED_MAX_ACTIVE_WORKERS: usize = 2;

/// The bytes in one `/proc/meminfo` `kB` unit.
const MEMINFO_UNIT_BYTES: u64 = 1024;

/// Which deployment topology the Docker Supervisor serves.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RuntimeMode {
    /// Desktop Local Space: loopback-only control API, loopback/gateway
    /// bridge proxy, `PUT /v1/local-space` registration, per-Computer volumes,
    /// `neha.local.supervisor=1` ownership marker, stops owned Workers on exit.
    #[default]
    Local,
    /// Containerized/single-host Standalone Space: non-loopback control API
    /// allowed, no bridge proxy, pre-existing Docker networks selected by
    /// egress mode, host-bind or shared-volume `Subpath` storage, leaves
    /// running Workers alive on graceful shutdown.
    Standalone,
}

impl RuntimeMode {
    /// Parses `NEHA_SUPERVISOR_MODE` / `--mode`.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "standalone" => Ok(Self::Standalone),
            other => Err(ConfigError::Invalid(format!(
                "NEHA_SUPERVISOR_MODE must be local or standalone, not {other:?}"
            ))),
        }
    }

    /// The canonical CLI and environment spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Standalone => "standalone",
        }
    }
}

/// Where the effective active Worker ceiling came from.
///
/// Operators read this at startup beside the resolved limits, so an estimated
/// Standalone ceiling is never mistaken for a configured one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaxActiveSource {
    /// An Operator set `NEHA_MAX_ACTIVE_WORKERS`.
    Configured,
    /// Standalone mode estimated a conservative ceiling from host memory.
    Estimated,
    /// Local mode left the ceiling unset, so no hard limit applies.
    Unlimited,
}

impl MaxActiveSource {
    /// The canonical spelling the startup log carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::Estimated => "estimated",
            Self::Unlimited => "unlimited",
        }
    }
}

/// The Hosted Worker admission limits a configuration resolves to.
///
/// Resolution is separate from [`Config`] itself because Standalone mode
/// estimates an unset active ceiling from the host's memory at startup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmissionSettings {
    /// The resolved active Worker ceiling, if one applies.
    pub max_active: Option<usize>,
    /// The resolved queue size derived from `max_active` unless configured.
    pub max_queue: usize,
    /// How `max_active` was chosen.
    pub max_active_source: MaxActiveSource,
}

/// Parses an optional positive integer Worker limit.
///
/// `NEHA_MAX_ACTIVE_WORKERS` and `NEHA_MAX_QUEUE_SIZE` accept a positive
/// whole number; `None`, an unset variable, or a blank value keeps the mode's
/// default. Zero, negative, fractional, and non-numeric values are refused
/// with the setting's name so a startup refusal names the offending value.
pub fn parse_worker_limit(value: Option<&str>, name: &str) -> Result<Option<usize>, ConfigError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<usize>()
        .ok()
        .filter(|limit| *limit > 0)
        .map(Some)
        .ok_or_else(|| {
            ConfigError::Invalid(format!("{name} must be a positive integer, not {raw:?}"))
        })
}

/// Estimates a conservative active Worker ceiling from host memory.
///
/// Standalone mode leaves headroom for the host's own services and other
/// containers: `floor(host_memory * 0.75 / worker_memory)`, with a floor of
/// [`MIN_ESTIMATED_MAX_ACTIVE_WORKERS`] so a small deployment can still serve
/// two Computers.
#[must_use]
pub fn estimate_max_active_workers(host_memory_bytes: u64, worker_memory_bytes: u64) -> usize {
    if worker_memory_bytes == 0 {
        return MIN_ESTIMATED_MAX_ACTIVE_WORKERS;
    }
    let capacity = (u128::from(host_memory_bytes) * 3 / 4) / u128::from(worker_memory_bytes);
    usize::try_from(capacity)
        .unwrap_or(usize::MAX)
        .max(MIN_ESTIMATED_MAX_ACTIVE_WORKERS)
}

/// Reads total host memory from `/proc/meminfo` in bytes.
///
/// `None` when the file does not exist or has no readable `MemTotal` line;
/// the caller then falls back to [`MIN_ESTIMATED_MAX_ACTIVE_WORKERS`].
fn host_memory_bytes() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_mem_total_bytes(&meminfo)
}

/// Parses `MemTotal` from a `/proc/meminfo` document into bytes.
fn parse_mem_total_bytes(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("MemTotal:"))?;
    let mut fields = line.split_whitespace();
    let kilobytes = fields.next()?.parse::<u64>().ok()?;
    if fields.next() != Some("kB") {
        return None;
    }
    kilobytes.checked_mul(MEMINFO_UNIT_BYTES)
}

/// Which Docker network a Standalone Worker joins.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EgressMode {
    /// Default: joins the public worker bridge network.
    #[default]
    Auto,
    /// Explicit public worker bridge network.
    Open,
    /// Joins only the internal Space network (no internet egress).
    Restricted,
}

impl EgressMode {
    /// Parses `NEHA_WORKER_EGRESS`.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim() {
            "auto" => Ok(Self::Auto),
            "open" => Ok(Self::Open),
            "restricted" => Ok(Self::Restricted),
            _ => Err(ConfigError::Invalid(
                "NEHA_WORKER_EGRESS must be auto, restricted, or open".to_owned(),
            )),
        }
    }

    /// The canonical environment spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Open => "open",
            Self::Restricted => "restricted",
        }
    }
}

/// How the Supervisor stores, clears, and mounts each Computer's Workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageBackend {
    /// Local mode: one Docker named volume per Computer (and Space).
    PerComputerVolume {
        /// The prefix of each Computer's Workspace volume.
        volume_prefix: String,
    },
    /// Standalone host bind-mount mode (Docker API >= 1.43).
    HostBind {
        /// Absolute host path to the deployment data directory, joined lexically.
        host_data_dir: PathBuf,
        /// Container mount point of the single-Space Workspaces tree.
        workspaces_dir: PathBuf,
        /// Container mount point of the multi-Space Spaces tree.
        spaces_dir: PathBuf,
    },
    /// Standalone shared named-volume `Subpath` mode (Docker API >= 1.45).
    SharedVolumeSubpath {
        /// Shared Docker named volume holding single-Space Workspaces.
        workspaces_volume: Option<String>,
        /// Shared Docker named volume holding hosted Spaces' Workspaces.
        spaces_volume: Option<String>,
        /// Container mount point of `workspaces_volume`.
        workspaces_dir: PathBuf,
        /// Container mount point of `spaces_volume`.
        spaces_dir: PathBuf,
    },
}

impl StorageBackend {
    /// The Docker API version prefix every versioned request uses.
    #[must_use]
    pub const fn api_version(&self) -> &'static str {
        match self {
            Self::HostBind { .. } => BIND_API_VERSION,
            Self::PerComputerVolume { .. } | Self::SharedVolumeSubpath { .. } => API_VERSION,
        }
    }

    /// The oldest Docker daemon API version this storage mode accepts.
    #[must_use]
    pub const fn minimum_api_version(&self) -> (u32, u32) {
        match self {
            Self::HostBind { .. } => MINIMUM_BIND_API_VERSION,
            Self::PerComputerVolume { .. } | Self::SharedVolumeSubpath { .. } => {
                MINIMUM_API_VERSION
            }
        }
    }

    /// The preferred Docker API version when the daemon supports it.
    #[must_use]
    pub const fn preferred_api_version(&self) -> (u32, u32) {
        PREFERRED_API_VERSION
    }

    /// Validates storage backend settings before any socket or Docker call.
    pub fn validate(&self) -> Result<(), ConfigError> {
        match self {
            Self::PerComputerVolume { volume_prefix } => {
                if !is_docker_name(volume_prefix) {
                    return Err(ConfigError::Invalid(
                        "the Workspace volume prefix is not a Docker volume name".to_owned(),
                    ));
                }
            }
            Self::HostBind {
                host_data_dir,
                workspaces_dir,
                spaces_dir,
            } => {
                if !is_absolute_posix_path(host_data_dir) {
                    return Err(ConfigError::Invalid(
                        "NEHA_HOST_DATA_DIR must be the absolute host path to the deployment data directory"
                            .to_owned(),
                    ));
                }
                validate_container_dir(workspaces_dir, "NEHA_CONTAINER_WORKSPACES_DIR")?;
                validate_container_dir(spaces_dir, "NEHA_CONTAINER_SPACES_DIR")?;
            }
            Self::SharedVolumeSubpath {
                workspaces_volume,
                spaces_volume,
                workspaces_dir,
                spaces_dir,
            } => {
                if workspaces_volume.is_none() && spaces_volume.is_none() {
                    return Err(ConfigError::Invalid(
                        "NEHA_WORKSPACES_VOLUME or NEHA_SPACES_VOLUME is required in volume mode"
                            .to_owned(),
                    ));
                }
                for name in [workspaces_volume, spaces_volume].into_iter().flatten() {
                    if !is_docker_name(name) {
                        return Err(ConfigError::Invalid(format!(
                            "{name:?} is not a Docker volume name"
                        )));
                    }
                }
                if let (Some(workspaces), Some(spaces)) = (workspaces_volume, spaces_volume)
                    && workspaces == spaces
                {
                    return Err(ConfigError::Invalid(
                        "NEHA_WORKSPACES_VOLUME and NEHA_SPACES_VOLUME must be different volumes"
                            .to_owned(),
                    ));
                }
                validate_container_dir(workspaces_dir, "NEHA_CONTAINER_WORKSPACES_DIR")?;
                validate_container_dir(spaces_dir, "NEHA_CONTAINER_SPACES_DIR")?;
            }
        }
        Ok(())
    }
}

/// Networking and host settings specific to [`RuntimeMode::Standalone`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StandaloneConfig {
    /// Internal URL Workers dial to reach the Space (`NEHA_SPACE_URL`).
    pub space_url: String,
    /// Optional deployment domain / `Host` header (`NEHA_PUBLIC_HOST`).
    pub public_host: Option<String>,
    /// Internal-only Docker network (`NEHA_WORKER_INTERNAL_NETWORK`).
    pub internal_network: String,
    /// Public-egress Docker worker bridge (`NEHA_WORKER_PUBLIC_NETWORK`).
    pub public_network: String,
    /// Worker egress policy (`NEHA_WORKER_EGRESS`).
    pub egress: EgressMode,
}

impl Default for StandaloneConfig {
    fn default() -> Self {
        Self {
            space_url: DEFAULT_SPACE_URL.to_owned(),
            public_host: None,
            internal_network: DEFAULT_INTERNAL_NETWORK.to_owned(),
            public_network: DEFAULT_PUBLIC_NETWORK.to_owned(),
            egress: EgressMode::Auto,
        }
    }
}

impl StandaloneConfig {
    /// Returns the Docker network selected by [`Self::egress`].
    #[must_use]
    pub fn selected_network(&self) -> &str {
        match self.egress {
            EgressMode::Restricted => &self.internal_network,
            EgressMode::Auto | EgressMode::Open => &self.public_network,
        }
    }

    fn validate(&mut self) -> Result<(), ConfigError> {
        self.space_url = self.space_url.trim().to_owned();
        if self.space_url.is_empty()
            || self
                .space_url
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ConfigError::Invalid(
                "NEHA_SPACE_URL must be an http:// or https:// URL".to_owned(),
            ));
        }
        let parsed = reqwest::Url::parse(&self.space_url).map_err(|_| {
            ConfigError::Invalid(format!(
                "NEHA_SPACE_URL {:?} is not an http:// or https:// URL",
                self.space_url
            ))
        })?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || parsed.fragment().is_some()
        {
            return Err(ConfigError::Invalid(format!(
                "NEHA_SPACE_URL {:?} must be an http:// or https:// URL with a host",
                self.space_url
            )));
        }
        self.public_host = self
            .public_host
            .take()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(public_host) = &self.public_host {
            crate::worker::validate_public_host(public_host, None, None)
                .map_err(|error| ConfigError::Invalid(error.to_string()))?;
        }
        if !is_docker_name(&self.internal_network) {
            return Err(ConfigError::Invalid(
                "NEHA_WORKER_INTERNAL_NETWORK is not a Docker network name".to_owned(),
            ));
        }
        if !is_docker_name(&self.public_network) {
            return Err(ConfigError::Invalid(
                "NEHA_WORKER_PUBLIC_NETWORK is not a Docker network name".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The resources every Worker receives.
///
/// A Hosted Computer runs a desktop: Xvnc, a window manager, and one Chromium
/// with its renderers. Chromium alone holds about a hundred threads, and the
/// cgroup `pids` counter counts threads, so the defaults are sized for a
/// desktop rather than for a bare container. The numbers match the container
/// Supervisor's; `docs/computer.md` records the choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resources {
    /// vCPU limit in billionths, the unit Docker's `NanoCpus` takes.
    pub nano_cpus: i64,
    /// Memory limit in bytes.
    pub memory_bytes: i64,
    /// Process and thread limit.
    pub pids_limit: i64,
    /// `/dev/shm` size in bytes.
    pub shm_bytes: i64,
    /// The Worker's orphan-disconnect window in seconds.
    ///
    /// `None` means the Supervisor was not configured, so it forwards nothing
    /// and the Worker keeps its own default.
    pub orphan_disconnect_seconds: Option<u64>,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            nano_cpus: 2_000_000_000,
            memory_bytes: 2 * 1024 * 1024 * 1024,
            pids_limit: 2048,
            shm_bytes: 256 * 1024 * 1024,
            orphan_disconnect_seconds: None,
        }
    }
}

impl Resources {
    /// Parses the command line's resource values.
    ///
    /// `cpus` is a positive decimal count; the three sizes accept Docker's
    /// `k`, `m`, and `g` suffixes as well as a plain byte count.
    pub fn parse(cpus: f64, memory: &str, pids: i64, shm: &str) -> Result<Self, ConfigError> {
        if !cpus.is_finite() || cpus <= 0.0 {
            return Err(ConfigError::Invalid(
                "the Worker CPU limit must be a positive number".to_owned(),
            ));
        }
        let nano_cpus = (cpus * 1_000_000_000.0).round();
        if nano_cpus < 1.0 || nano_cpus > i64::MAX as f64 {
            return Err(ConfigError::Invalid(
                "the Worker CPU limit is out of range".to_owned(),
            ));
        }
        if pids <= 0 {
            return Err(ConfigError::Invalid(
                "the Worker process limit must be a positive number".to_owned(),
            ));
        }
        Ok(Self {
            nano_cpus: nano_cpus as i64,
            memory_bytes: memory_size(memory, "NEHA_WORKER_MEMORY")?,
            pids_limit: pids,
            shm_bytes: memory_size(shm, "NEHA_WORKER_SHM_SIZE")?,
            orphan_disconnect_seconds: None,
        })
    }
}

/// Parses `NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS`.
///
/// `None` means the Supervisor was not configured, so it forwards nothing and
/// the Worker keeps its own default window. A configured value must be a
/// positive whole number of seconds.
pub fn parse_orphan_disconnect(value: Option<&str>) -> Result<Option<u64>, ConfigError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Some)
        .ok_or_else(|| {
            ConfigError::Invalid(format!(
                "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS must be a positive number of seconds, not {raw:?}"
            ))
        })
}

/// Parses a Docker size such as `2g`, `256m`, `1024k`, or `123`.
pub fn memory_size(value: &str, name: &str) -> Result<i64, ConfigError> {
    let text = value.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err(ConfigError::Invalid(format!("{name} is empty")));
    }
    let units = [
        ('k', 1024_u64),
        ('m', 1024 * 1024),
        ('g', 1024 * 1024 * 1024),
    ];
    let (number, multiplier) = match units.iter().find(|(unit, _)| text.ends_with(*unit)) {
        Some((_, multiplier)) => (&text[..text.len() - 1], *multiplier),
        None => (text.as_str(), 1),
    };
    let value = number.parse::<f64>().map_err(|_| {
        ConfigError::Invalid(format!(
            "{name} must be a byte count such as 512m or 2g, not {value:?}"
        ))
    })?;
    let size = value * multiplier as f64;
    if !size.is_finite() || size < 1.0 || size > i64::MAX as f64 {
        return Err(ConfigError::Invalid(format!(
            "{name} must be a positive size, not {value:?}"
        )));
    }
    Ok(size.round() as i64)
}

/// Parses the control API's bind address, defaulting its port.
pub fn parse_bind(value: &str, default_port: u16) -> Result<SocketAddr, ConfigError> {
    let value = value.trim();
    if let Ok(address) = value.parse::<SocketAddr>() {
        return Ok(address);
    }
    value.parse::<IpAddr>().map_or_else(
        |_| {
            Err(ConfigError::Invalid(format!(
                "{value:?} is not an IP address with an optional port"
            )))
        },
        |address| Ok(SocketAddr::new(address, default_port)),
    )
}

/// Whether a Docker volume or network name is valid.
#[must_use]
pub fn is_docker_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    value.len() <= 255 && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// Whether a host path is a non-empty absolute POSIX path without `..` segments.
#[must_use]
pub fn is_absolute_posix_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    if !text.starts_with('/') || text.contains('\0') {
        return false;
    }
    !path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn validate_container_dir(path: &Path, name: &str) -> Result<(), ConfigError> {
    if path.as_os_str().is_empty() || path.to_str().is_some_and(|text| text.contains('\0')) {
        return Err(ConfigError::Invalid(format!(
            "{name} must name a directory"
        )));
    }
    Ok(())
}

/// One startup refusal, before any socket is bound.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A value is missing or does not satisfy its contract.
    #[error("{0}")]
    Invalid(String),
}

/// The settings the Docker Supervisor runs with.
///
/// The command line fills every field; the crate validates before a socket is
/// bound. Public fields keep the command line a straight translation of its
/// flags instead of a second configuration vocabulary.
#[derive(Clone, Debug)]
pub struct Config {
    /// Whether this Supervisor serves a Local Space or a Standalone deployment.
    pub mode: RuntimeMode,
    /// The Bearer token the Space must present.
    pub token: String,
    /// The control API's bind address (loopback-only in Local mode).
    pub bind: SocketAddr,
    /// The Local bridge's address; `None` lets the platform choose.
    pub bridge_bind: Option<IpAddr>,
    /// The Local bridge's port; zero asks the operating system for a free port.
    pub bridge_port: u16,
    /// The Worker image when a Space names none.
    pub image: String,
    /// The minimal Worker binary image used to install the Worker entry point
    /// into a named volume (`NEHA_WORKER_BIN_IMAGE`).
    ///
    /// `None` keeps the single-image mode where the Worker image supplies the
    /// entry point itself.
    pub worker_bin_image: Option<String>,
    /// Operator-approved prefixes for Worker image overrides.
    ///
    /// The configured default image is always trusted; an empty policy
    /// authorizes no override.
    pub image_allowlist: WorkerImageAllowlist,
    /// Whether `ensure_worker` pulls a missing Worker image automatically.
    pub pull_missing: bool,
    /// How Workspaces are stored, cleared, and mounted into Workers.
    pub storage: StorageBackend,
    /// The Docker bridge network that holds Local Workers on Linux.
    pub network: String,
    /// Networking and host settings used in [`RuntimeMode::Standalone`].
    pub standalone: StandaloneConfig,
    /// The resources every Worker receives.
    pub resources: Resources,
    /// The optional active Hosted Worker ceiling (`NEHA_MAX_ACTIVE_WORKERS`).
    ///
    /// `None` keeps the mode's default: Local mode stays unlimited while
    /// Standalone mode estimates a ceiling from host memory.
    pub max_active_workers: Option<usize>,
    /// The optional queue size (`NEHA_MAX_QUEUE_SIZE`).
    ///
    /// `None` derives the queue from the active ceiling with
    /// [`AdmissionConfig::new`]'s rule.
    pub max_queue_size: Option<usize>,
    /// The Docker endpoint; `None` probes the daemon's well-known sockets.
    pub docker_host: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: RuntimeMode::Local,
            token: String::new(),
            bind: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            bridge_bind: None,
            bridge_port: DEFAULT_BRIDGE_PORT,
            image: default_image(),
            worker_bin_image: None,
            image_allowlist: WorkerImageAllowlist::default(),
            pull_missing: true,
            storage: StorageBackend::PerComputerVolume {
                volume_prefix: DEFAULT_VOLUME_PREFIX.to_owned(),
            },
            network: DEFAULT_NETWORK.to_owned(),
            standalone: StandaloneConfig::default(),
            resources: Resources::default(),
            max_active_workers: None,
            max_queue_size: None,
            docker_host: None,
        }
    }
}

impl Config {
    /// Refuses settings that would expose the Supervisor or confuse Docker.
    pub fn validate(mut self) -> Result<Self, ConfigError> {
        if self.token.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "NEHA_SUPERVISOR_TOKEN is required: the Space authenticates every control request with it"
                    .to_owned(),
            ));
        }
        if self
            .token
            .chars()
            .any(|character| character.is_ascii_whitespace() || character.is_control())
        {
            return Err(ConfigError::Invalid(
                "the Supervisor token must not contain whitespace or control characters".to_owned(),
            ));
        }
        match self.mode {
            RuntimeMode::Local => {
                if !self.bind.ip().is_loopback() {
                    return Err(ConfigError::Invalid(format!(
                        "the control API must bind a loopback address, not {}",
                        self.bind.ip()
                    )));
                }
                if !matches!(self.storage, StorageBackend::PerComputerVolume { .. }) {
                    return Err(ConfigError::Invalid(
                        "Local mode requires per-Computer named volume storage".to_owned(),
                    ));
                }
                if !is_docker_name(&self.network) {
                    return Err(ConfigError::Invalid(
                        "the Worker network is not a Docker network name".to_owned(),
                    ));
                }
            }
            RuntimeMode::Standalone => {
                if matches!(self.storage, StorageBackend::PerComputerVolume { .. }) {
                    return Err(ConfigError::Invalid(
                        "Standalone mode requires host bind or shared volume Subpath storage"
                            .to_owned(),
                    ));
                }
                self.standalone.validate()?;
            }
        }
        self.storage.validate()?;
        self.image = self.image.trim().to_owned();
        if self.image.is_empty()
            || self
                .image
                .chars()
                .any(|character| character.is_ascii_whitespace() || character.is_control())
        {
            return Err(ConfigError::Invalid(
                "the Worker image is not an image reference".to_owned(),
            ));
        }
        self.worker_bin_image = self
            .worker_bin_image
            .take()
            .map(|image| image.trim().to_owned())
            .filter(|image| !image.is_empty());
        if let Some(image) = &self.worker_bin_image
            && image
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ConfigError::Invalid(
                "NEHA_WORKER_BIN_IMAGE is not an image reference".to_owned(),
            ));
        }
        if self.resources.orphan_disconnect_seconds == Some(0) {
            return Err(ConfigError::Invalid(
                "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS must be a positive number of seconds"
                    .to_owned(),
            ));
        }
        if self.resources.memory_bytes < 1
            || self.resources.nano_cpus < 1
            || self.resources.pids_limit < 1
            || self.resources.shm_bytes < 1
        {
            return Err(ConfigError::Invalid(
                "the Worker resource limits must be positive".to_owned(),
            ));
        }
        if self.max_active_workers == Some(0) {
            return Err(ConfigError::Invalid(
                "NEHA_MAX_ACTIVE_WORKERS must be a positive integer".to_owned(),
            ));
        }
        if self.max_queue_size == Some(0) {
            return Err(ConfigError::Invalid(
                "NEHA_MAX_QUEUE_SIZE must be a positive integer".to_owned(),
            ));
        }
        Ok(self)
    }

    /// Resolves the Hosted Worker admission limits this configuration gives.
    ///
    /// Local mode leaves an unset ceiling unlimited. Standalone mode estimates
    /// one from the host's memory and the configured Worker memory limit, with
    /// a floor of two when the host memory cannot be read. An explicit
    /// `NEHA_MAX_ACTIVE_WORKERS` always wins.
    #[must_use]
    pub fn admission_settings(&self) -> AdmissionSettings {
        self.admission_settings_with_host_memory(host_memory_bytes())
    }

    /// Resolves admission limits with an explicit host memory reading.
    fn admission_settings_with_host_memory(
        &self,
        host_memory_bytes: Option<u64>,
    ) -> AdmissionSettings {
        let (max_active, max_active_source) = match self.max_active_workers {
            Some(limit) => (Some(limit), MaxActiveSource::Configured),
            None => match self.mode {
                RuntimeMode::Local => (None, MaxActiveSource::Unlimited),
                RuntimeMode::Standalone => {
                    let estimated =
                        host_memory_bytes.map_or(MIN_ESTIMATED_MAX_ACTIVE_WORKERS, |host_memory| {
                            estimate_max_active_workers(
                                host_memory,
                                u64::try_from(self.resources.memory_bytes).unwrap_or(0),
                            )
                        });
                    (Some(estimated), MaxActiveSource::Estimated)
                }
            },
        };
        let mut admission = AdmissionConfig::new(max_active);
        if let Some(max_queue) = self.max_queue_size {
            admission.max_queue = max_queue;
        }
        AdmissionSettings {
            max_active,
            max_queue: admission.max_queue,
            max_active_source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_sizes_follow_the_supervisor_contract() {
        assert_eq!(memory_size("2g", "size").unwrap(), 2 * 1024 * 1024 * 1024);
        assert_eq!(memory_size("256m", "size").unwrap(), 256 * 1024 * 1024);
        assert_eq!(memory_size("1024k", "size").unwrap(), 1024 * 1024);
        assert_eq!(memory_size("2G", "size").unwrap(), 2 * 1024 * 1024 * 1024);
        assert_eq!(memory_size("123", "size").unwrap(), 123);
        assert_eq!(memory_size("1.5g", "size").unwrap(), 1_610_612_736);
        assert_eq!(memory_size("512m", "size").unwrap(), 512 * 1024 * 1024);
        assert_eq!(memory_size("1g", "size").unwrap(), 1024 * 1024 * 1024);
        assert_eq!(memory_size("1024", "size").unwrap(), 1024);
        assert!(memory_size("", "size").is_err());
        assert!(memory_size("x", "size").is_err());
        assert!(memory_size("-1", "size").is_err());
        assert!(memory_size("0", "size").is_err());
    }

    #[test]
    fn resources_convert_cpus_to_nano_cpus() {
        let resources = Resources::parse(2.0, "2g", 2048, "256m").unwrap();
        assert_eq!(resources.nano_cpus, 2_000_000_000);
        assert_eq!(resources.memory_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(resources.pids_limit, 2048);
        assert_eq!(resources.shm_bytes, 256 * 1024 * 1024);
        assert_eq!(resources.orphan_disconnect_seconds, None);
        assert!(Resources::parse(0.0, "2g", 2048, "256m").is_err());
        assert!(Resources::parse(1.0, "2g", 0, "256m").is_err());
    }

    #[test]
    fn the_orphan_disconnect_window_is_optional_and_positive() {
        assert_eq!(parse_orphan_disconnect(None).unwrap(), None);
        assert_eq!(parse_orphan_disconnect(Some("1800")).unwrap(), Some(1800));
        assert_eq!(parse_orphan_disconnect(Some(" 900 ")).unwrap(), Some(900));
        assert_eq!(
            parse_worker_limit(Some("  "), "NEHA_MAX_QUEUE_SIZE").unwrap(),
            None,
            "blank compose passthrough means unset"
        );
        for raw in ["0", "-1", "1.5", "abc", "18446744073709551616"] {
            let error = parse_orphan_disconnect(Some(raw)).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS"),
                "{error}"
            );
            assert!(error.to_string().contains(raw), "{error}");
        }
    }

    #[test]
    fn the_default_image_is_versioned() {
        assert_eq!(
            default_image(),
            format!("ghcr.io/suraciii/neha-worker:{}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn binds_name_an_ip_and_an_optional_port() {
        assert_eq!(
            parse_bind("127.0.0.1:9000", DEFAULT_PORT).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 9000))
        );
        assert_eq!(
            parse_bind("127.0.0.1", DEFAULT_PORT).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT))
        );
        assert_eq!(
            parse_bind("0.0.0.0", 9001).unwrap(),
            SocketAddr::from(([0, 0, 0, 0], 9001))
        );
        assert_eq!(
            parse_bind("0.0.0.0:9002", 9001).unwrap(),
            SocketAddr::from(([0, 0, 0, 0], 9002))
        );
        assert!(parse_bind("localhost", DEFAULT_PORT).is_err());
        assert!(parse_bind("127.0.0.1:not-a-port", DEFAULT_PORT).is_err());
    }

    #[test]
    fn local_configuration_refuses_a_wildcard_control_api() {
        let config = Config {
            token: "secret".to_owned(),
            ..Config::default()
        };
        assert!(config.clone().validate().is_ok());

        let wildcard = Config {
            bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            ..config.clone()
        };
        assert!(wildcard.validate().is_err());

        let missing_token = Config {
            token: String::new(),
            ..Config::default()
        };
        assert!(missing_token.validate().is_err());
    }

    #[test]
    fn standalone_configuration_allows_wildcard_bind_and_validates_storage_and_egress() {
        let bind_config = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            image: DEFAULT_STANDALONE_IMAGE.to_owned(),
            pull_missing: false,
            storage: StorageBackend::HostBind {
                host_data_dir: PathBuf::from("/var/lib/neha/data"),
                workspaces_dir: PathBuf::from("/workspaces"),
                spaces_dir: PathBuf::from("/spaces"),
            },
            ..Config::default()
        };
        assert_eq!(bind_config.storage.api_version(), "v1.43");
        assert_eq!(bind_config.storage.minimum_api_version(), (1, 43));
        assert!(bind_config.clone().validate().is_ok());

        // Relative or empty NEHA_HOST_DATA_DIR is refused in HostBind mode.
        for bad_dir in ["", "relative/data", "/var/lib/../data"] {
            let mut bad = bind_config.clone();
            bad.storage = StorageBackend::HostBind {
                host_data_dir: PathBuf::from(bad_dir),
                workspaces_dir: PathBuf::from("/workspaces"),
                spaces_dir: PathBuf::from("/spaces"),
            };
            assert!(bad.validate().is_err(), "{bad_dir:?} must be refused");
        }

        // Shared volume mode requires distinct valid Docker volume names and API 1.45.
        let mut volume_config = bind_config.clone();
        volume_config.storage = StorageBackend::SharedVolumeSubpath {
            workspaces_volume: Some("neha-workspaces".to_owned()),
            spaces_volume: Some("neha-spaces".to_owned()),
            workspaces_dir: PathBuf::from("/workspaces"),
            spaces_dir: PathBuf::from("/spaces"),
        };
        assert_eq!(volume_config.storage.api_version(), "v1.45");
        assert_eq!(volume_config.storage.minimum_api_version(), (1, 45));
        assert!(volume_config.clone().validate().is_ok());

        let mut duplicate = volume_config.clone();
        duplicate.storage = StorageBackend::SharedVolumeSubpath {
            workspaces_volume: Some("neha-workspaces".to_owned()),
            spaces_volume: Some("neha-workspaces".to_owned()),
            workspaces_dir: PathBuf::from("/workspaces"),
            spaces_dir: PathBuf::from("/spaces"),
        };
        let error = duplicate.validate().unwrap_err().to_string();
        assert!(error.contains("different volumes"), "{error}");

        let mut invalid_name = volume_config.clone();
        invalid_name.storage = StorageBackend::SharedVolumeSubpath {
            workspaces_volume: Some("-bad".to_owned()),
            spaces_volume: None,
            workspaces_dir: PathBuf::from("/workspaces"),
            spaces_dir: PathBuf::from("/spaces"),
        };
        assert!(invalid_name.validate().is_err());

        // Egress modes select the expected Docker network.
        assert_eq!(EgressMode::parse("auto").unwrap(), EgressMode::Auto);
        assert_eq!(EgressMode::parse("open").unwrap(), EgressMode::Open);
        assert_eq!(
            EgressMode::parse("restricted").unwrap(),
            EgressMode::Restricted
        );
        assert!(EgressMode::parse("sometimes").is_err());

        let mut standalone = StandaloneConfig::default();
        assert_eq!(standalone.selected_network(), DEFAULT_PUBLIC_NETWORK);
        standalone.egress = EgressMode::Open;
        assert_eq!(standalone.selected_network(), DEFAULT_PUBLIC_NETWORK);
        standalone.egress = EgressMode::Restricted;
        assert_eq!(standalone.selected_network(), DEFAULT_INTERNAL_NETWORK);
    }

    #[test]
    fn docker_names_follow_the_daemon_grammar() {
        for name in ["neha-local-ws", "a", "a.b-c_1"] {
            assert!(is_docker_name(name), "{name} is a Docker name");
        }
        for name in ["", "-x", ".x", "a/b", "a b", "é"] {
            assert!(!is_docker_name(name), "{name} is not a Docker name");
        }
    }

    #[test]
    fn worker_limits_are_optional_positive_integers() {
        assert_eq!(
            parse_worker_limit(None, "NEHA_MAX_ACTIVE_WORKERS").unwrap(),
            None
        );
        assert_eq!(
            parse_worker_limit(Some(" 4 "), "NEHA_MAX_ACTIVE_WORKERS").unwrap(),
            Some(4)
        );
        assert_eq!(
            parse_worker_limit(Some("  "), "NEHA_MAX_QUEUE_SIZE").unwrap(),
            None,
            "blank compose passthrough means unset"
        );
        for raw in ["0", "-1", "1.5", "abc", "18446744073709551616"] {
            let error = parse_worker_limit(Some(raw), "NEHA_MAX_ACTIVE_WORKERS").unwrap_err();
            let message = error.to_string();
            assert!(message.contains("NEHA_MAX_ACTIVE_WORKERS"), "{message}");
            assert!(message.contains("positive integer"), "{message}");
        }
    }

    #[test]
    fn zero_worker_limits_are_refused_before_startup() {
        for (max_active_workers, max_queue_size) in
            [(Some(0), None), (None, Some(0)), (Some(0), Some(0))]
        {
            let config = Config {
                token: "secret".to_owned(),
                max_active_workers,
                max_queue_size,
                ..Config::default()
            };
            let message = config.validate().unwrap_err().to_string();
            let expected = if max_active_workers == Some(0) {
                "NEHA_MAX_ACTIVE_WORKERS"
            } else {
                "NEHA_MAX_QUEUE_SIZE"
            };
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn a_blank_worker_binary_image_disables_injection_and_a_malformed_one_is_refused() {
        let base = Config {
            token: "secret".to_owned(),
            ..Config::default()
        };

        let blank = Config {
            worker_bin_image: Some("   ".to_owned()),
            ..base.clone()
        }
        .validate()
        .unwrap();
        assert_eq!(blank.worker_bin_image, None);

        let trimmed = Config {
            worker_bin_image: Some(" worker-bin:1 ".to_owned()),
            ..base.clone()
        }
        .validate()
        .unwrap();
        assert_eq!(trimmed.worker_bin_image.as_deref(), Some("worker-bin:1"));

        let error = Config {
            worker_bin_image: Some("worker bin:1".to_owned()),
            ..base
        }
        .validate()
        .unwrap_err()
        .to_string();
        assert!(error.contains("NEHA_WORKER_BIN_IMAGE"), "{error}");
    }

    #[test]
    fn standalone_estimates_a_ceiling_from_host_memory() {
        // 16 GiB host, 2 GiB Worker: floor(16 * 0.75 / 2) = 6.
        assert_eq!(
            estimate_max_active_workers(16 * 1024 * 1024 * 1024, 2 * 1024 * 1024 * 1024),
            6
        );
        // 10 GiB host, 3 GiB Worker: floor(7.5 / 3) = 2.
        assert_eq!(
            estimate_max_active_workers(10 * 1024 * 1024 * 1024, 3 * 1024 * 1024 * 1024),
            2
        );
        // A tiny host still allows two Workers.
        assert_eq!(
            estimate_max_active_workers(1024 * 1024 * 1024, 2 * 1024 * 1024 * 1024),
            2
        );
        assert_eq!(estimate_max_active_workers(1024 * 1024 * 1024, 0), 2);
        assert_eq!(
            parse_mem_total_bytes("MemTotal:       16384000 kB\nMemFree: 1 kB\n"),
            Some(16_777_216_000)
        );
        assert_eq!(parse_mem_total_bytes("MemFree: 1 kB\n"), None);
        assert_eq!(parse_mem_total_bytes("MemTotal: 100 MB\n"), None);
        assert_eq!(parse_mem_total_bytes("MemTotal: not-a-number kB\n"), None);
    }

    #[test]
    fn admission_defaults_follow_the_mode_and_operator_overrides() {
        let local = Config {
            mode: RuntimeMode::Local,
            token: "secret".to_owned(),
            ..Config::default()
        };
        assert_eq!(
            local.admission_settings_with_host_memory(Some(16 * 1024 * 1024 * 1024)),
            AdmissionSettings {
                max_active: None,
                max_queue: 0,
                max_active_source: MaxActiveSource::Unlimited,
            }
        );

        let standalone = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            ..Config::default()
        };
        // 16 GiB host and the default 2 GiB Worker allow 6 active Workers.
        let estimated =
            standalone.admission_settings_with_host_memory(Some(16 * 1024 * 1024 * 1024));
        assert_eq!(
            estimated,
            AdmissionSettings {
                max_active: Some(6),
                max_queue: 16,
                max_active_source: MaxActiveSource::Estimated,
            }
        );
        // Without a readable /proc/meminfo the conservative floor is two.
        let fallback = standalone.admission_settings_with_host_memory(None);
        assert_eq!(fallback.max_active, Some(2));
        assert_eq!(fallback.max_queue, 16);
        assert_eq!(fallback.max_active_source, MaxActiveSource::Estimated);

        // An explicit Operator limit overrides the estimation and queue default.
        let configured = Config {
            max_active_workers: Some(3),
            max_queue_size: Some(5),
            ..standalone.clone()
        };
        assert_eq!(
            configured.admission_settings_with_host_memory(Some(16 * 1024 * 1024 * 1024)),
            AdmissionSettings {
                max_active: Some(3),
                max_queue: 5,
                max_active_source: MaxActiveSource::Configured,
            }
        );
        let local_configured = Config {
            max_active_workers: Some(2),
            ..local
        };
        assert_eq!(
            local_configured.admission_settings_with_host_memory(None),
            AdmissionSettings {
                max_active: Some(2),
                max_queue: 16,
                max_active_source: MaxActiveSource::Configured,
            }
        );
    }
}
