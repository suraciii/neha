//! Startup settings for the local Supervisor and the bridge proxy.
//!
//! Every value has a default that works on a developer machine. The command
//! line overrides a default; [`Config::validate`] refuses a combination that
//! would widen the Supervisor's reach beyond this machine.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The Docker API version every versioned request uses.
///
/// Named-volume mounts work on older engines, but the local Supervisor keeps
/// one floor so a deployment cannot silently change behavior: Docker Engine
/// 26.0 was the first release with API 1.45.
pub const API_VERSION: &str = "v1.45";

/// The oldest Docker API version the local Supervisor starts against.
pub const MINIMUM_API_VERSION: (u32, u32) = (1, 45);

/// The port the control API listens on by default.
pub const DEFAULT_PORT: u16 = 8787;

/// The port the bridge proxy listens on by default.
pub const DEFAULT_BRIDGE_PORT: u16 = 8790;

/// The prefix of the named volume that holds one Computer's Workspace.
pub const DEFAULT_VOLUME_PREFIX: &str = "neha-local-ws";

/// The Linux bridge network that holds local Workers.
pub const DEFAULT_NETWORK: &str = "neha-local-workers";

/// The Worker image a local Supervisor pulls when the Space names none.
#[must_use]
pub fn default_image() -> String {
    format!("ghcr.io/suraciii/neha-worker:{}", env!("CARGO_PKG_VERSION"))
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
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            nano_cpus: 2_000_000_000,
            memory_bytes: 2 * 1024 * 1024 * 1024,
            pids_limit: 2048,
            shm_bytes: 256 * 1024 * 1024,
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
        })
    }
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

/// Whether an address may carry the bridge or control API.
///
/// The bridge exposes the Space's loopback-only routes with a token the
/// container holds, so it binds a loopback address or the private address of
/// the Docker bridge. A wildcard or public address is refused: neither the
/// control API nor the bridge may become reachable from another machine.
#[must_use]
pub fn is_local_bind(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_local_v4(address),
        IpAddr::V6(address) => is_local_v6(address),
    }
}

fn is_local_v4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    address.is_loopback()
        || address.is_private()
        || address.is_link_local()
        // Docker Desktop and some daemons put a bridge in the shared range.
        || (octets[0] == 100 && (64..128).contains(&octets[1]))
}

fn is_local_v6(address: Ipv6Addr) -> bool {
    let segments = address.segments();
    address.is_loopback() || (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80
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

/// One startup refusal, before any socket is bound.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A value is missing or does not satisfy its contract.
    #[error("{0}")]
    Invalid(String),
}

/// The settings the local Supervisor runs with.
///
/// The command line fills every field; the crate validates before a socket is
/// bound. Public fields keep the command line a straight translation of its
/// flags instead of a second configuration vocabulary.
#[derive(Clone, Debug)]
pub struct Config {
    /// The Bearer token the Space must present.
    pub token: String,
    /// The loopback address of the control API.
    pub bind: SocketAddr,
    /// The bridge's address; `None` lets the platform choose.
    pub bridge_bind: Option<IpAddr>,
    /// The bridge's port; zero asks the operating system for a free port.
    pub bridge_port: u16,
    /// The Worker image when a Space names none.
    pub image: String,
    /// The prefix of each Computer's Workspace volume.
    pub volume_prefix: String,
    /// The Docker bridge network that holds Workers on Linux.
    pub network: String,
    /// The resources every Worker receives.
    pub resources: Resources,
    /// The Docker endpoint; `None` probes the daemon's well-known sockets.
    pub docker_host: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            token: String::new(),
            bind: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            bridge_bind: None,
            bridge_port: DEFAULT_BRIDGE_PORT,
            image: default_image(),
            volume_prefix: DEFAULT_VOLUME_PREFIX.to_owned(),
            network: DEFAULT_NETWORK.to_owned(),
            resources: Resources::default(),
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
        if !self.bind.ip().is_loopback() {
            return Err(ConfigError::Invalid(format!(
                "the control API must bind a loopback address, not {}",
                self.bind.ip()
            )));
        }
        if let Some(bridge_bind) = self.bridge_bind
            && !is_local_bind(bridge_bind)
        {
            return Err(ConfigError::Invalid(format!(
                "the bridge must bind a loopback or private address, not {bridge_bind}"
            )));
        }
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
        if !is_docker_name(&self.volume_prefix) {
            return Err(ConfigError::Invalid(
                "the Workspace volume prefix is not a Docker volume name".to_owned(),
            ));
        }
        if !is_docker_name(&self.network) {
            return Err(ConfigError::Invalid(
                "the Worker network is not a Docker network name".to_owned(),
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
        Ok(self)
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
        assert!(Resources::parse(0.0, "2g", 2048, "256m").is_err());
        assert!(Resources::parse(1.0, "2g", 0, "256m").is_err());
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
        assert!(parse_bind("localhost", DEFAULT_PORT).is_err());
        assert!(parse_bind("127.0.0.1:not-a-port", DEFAULT_PORT).is_err());
    }

    #[test]
    fn only_local_addresses_may_carry_the_api_or_bridge() {
        for address in ["127.0.0.1", "192.168.1.4", "172.20.0.1", "10.0.0.2", "::1"] {
            assert!(
                is_local_bind(address.parse().unwrap()),
                "{address} should be a local bind"
            );
        }
        for address in ["0.0.0.0", "::", "8.8.8.8", "203.0.113.5"] {
            assert!(
                !is_local_bind(address.parse().unwrap()),
                "{address} should not be a local bind"
            );
        }
    }

    #[test]
    fn configuration_refuses_a_wildcard_control_api_or_public_bridge() {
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

        let public_bridge = Config {
            bridge_bind: Some(IpAddr::from([203, 0, 113, 5])),
            ..config.clone()
        };
        assert!(public_bridge.validate().is_err());

        let missing_token = Config {
            token: String::new(),
            ..Config::default()
        };
        assert!(missing_token.validate().is_err());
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
}
