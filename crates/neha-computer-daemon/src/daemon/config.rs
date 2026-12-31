//! What a Computer daemon serves: one Space, one credential, one Workspace.
//!
//! A Local Computer loads this record from its pairing table; a Hosted Worker
//! reads the same fields from the container environment. The URL rules live
//! here so the channel, the worker runtime, and the pairing table all judge an
//! origin the same way.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER;

/// The environment variable a Bot's shell reads for the bridge origin.
pub const BRIDGE_ORIGIN_ENV: &str = "NEHA_BRIDGE_ORIGIN";
/// The environment variable a Bot's shell reads for the bridge gate cookie.
pub const BRIDGE_GATE_ENV: &str = "NEHA_BRIDGE_GATE";
/// The environment variable that caps one Computer's background sessions
/// across all Bots.
pub const MAX_BACKGROUND_PROCESSES_ENV: &str = "NEHA_MAX_BACKGROUND_PROCESSES";

/// The stable self-hosted direct target saved for one Space.
///
/// This mirrors the wire shape of the CLI's direct target. It lives here
/// rather than in the CLI because the pairing table belongs to this crate, and
/// `neha-computer` must not link the P2P client; the CLI converts at the
/// boundary.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectTarget {
    /// The Space's endpoint id, base64url encoded.
    pub endpoint_id: String,
    /// Filtered LAN and Tailscale hints, `ip:port`.
    #[serde(default)]
    pub hints: Vec<String>,
    /// The self-hosted relay origin, when one is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// The pinned relay CA SHA-256, lowercase hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_sha256: Option<String>,
    /// The relay's QUIC address discovery port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qad_port: Option<u16>,
    /// A bearer token for the relay; empty for a pure-LAN Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    /// The Host session cookie name, when the peer also signs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_name: Option<String>,
    /// The Space identity, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Space address, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_address: Option<String>,
    /// The Space display name, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
}

impl std::fmt::Debug for DirectTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectTarget")
            .field("endpoint_id", &self.endpoint_id)
            .field("hints", &self.hints.len())
            .field("relay_url", &self.relay_url)
            .field("ca_sha256", &self.ca_sha256.as_ref().map(|_| "<redacted>"))
            .field("qad_port", &self.qad_port)
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "<redacted>"),
            )
            .field("cookie_name", &self.cookie_name)
            .field("space_id", &self.space_id)
            .field("space_address", &self.space_address)
            .field("space_name", &self.space_name)
            .finish()
    }
}

/// The local loopback bridge that fronts one direct Space at runtime.
///
/// Never persisted: each `neha computer run` starts an ephemeral bridge and
/// fills this in for the daemon it launches. The gate cookie is a capability
/// for exactly [`Self::origin`], so it is never sent to another origin.
#[derive(Clone, PartialEq, Eq)]
pub struct BridgeAccess {
    /// The loopback bridge origin the daemon dials.
    pub origin: String,
    /// The full `_neha_bridge_gate=<secret>` cookie header value.
    pub gate_cookie: String,
    /// The canonical peer origin the bridge fronts.
    pub peer_origin: String,
}

impl std::fmt::Debug for BridgeAccess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgeAccess")
            .field("origin", &self.origin)
            .field("gate_cookie", &"<redacted>")
            .field("peer_origin", &self.peer_origin)
            .finish()
    }
}

/// The bridge capability a daemon hands to a Bot's shell environment.
///
/// The daemon's own Bot client and the CLI's Bot mode share this reading: both
/// environment variables must be present, the origin must match the Space URL
/// the shell was handed, and the cookie is offered only to that exact origin.
#[derive(Clone)]
pub struct BotBridge {
    origin: String,
    gate_cookie: String,
}

impl std::fmt::Debug for BotBridge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BotBridge")
            .field("origin", &self.origin)
            .field("gate_cookie", &"<redacted>")
            .finish()
    }
}

impl BotBridge {
    /// Binds the gate cookie to one exact bridge origin.
    pub fn new(origin: impl Into<String>, gate_cookie: impl Into<String>) -> Self {
        Self {
            origin: origin.into(),
            gate_cookie: gate_cookie.into(),
        }
    }

    /// Reads the bridge origin and gate cookie from the environment, when they
    /// name the Space URL the Bot's shell was handed.
    pub fn from_env(space_url: &str) -> Option<Self> {
        let origin = std::env::var(BRIDGE_ORIGIN_ENV).ok()?;
        let origin = origin.trim();
        if origin.is_empty() || !same_origin(space_url, origin) {
            return None;
        }
        let gate_cookie = std::env::var(BRIDGE_GATE_ENV).ok()?;
        if gate_cookie.trim().is_empty() {
            return None;
        }

        Some(Self::new(origin, gate_cookie))
    }

    /// Returns the gate cookie header value only for a request to the bridge
    /// origin.
    pub fn cookie_for_url(&self, url: &str) -> Option<&str> {
        same_origin(url, &self.origin).then_some(self.gate_cookie.as_str())
    }
}

/// What a paired machine remembers about one Space, or what a worker container
/// is started with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The stable identity of this Space in the machine's pairing table.
    ///
    /// A Local Space reached through its own browser hostname keeps
    /// `http://neha-<hash>.localhost` without the port that changes at every
    /// start; every other Space keeps its whole origin.
    pub space_key: String,
    /// The Space's base URL.
    pub space_url: String,
    /// The Computer this machine is.
    pub computer: String,
    /// The token the Space admits this machine with.
    pub token: String,
    /// The directory that holds one folder per Bot.
    pub workspace: PathBuf,
    /// How many background sessions this Computer may keep across all Bots.
    #[serde(
        default = "default_max_background_processes",
        skip_serializing_if = "is_default_max_background_processes"
    )]
    pub max_background_processes: usize,
    /// Whether this machine explicitly trusts this Space's self-built binary.
    ///
    /// This is a local opt-in stored in the pairing record. It is combined
    /// with the environment and command-line policy with logical OR; none of
    /// them can silently revoke another explicit opt-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_space_builds: bool,
    /// The saved self-hosted direct target, when this Space is paired over P2P.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<DirectTarget>,
    /// The local bridge this process started for a direct target.
    ///
    /// Never serialized: the pairing table keeps the canonical peer origin and
    /// each `neha computer run` starts a fresh ephemeral bridge.
    #[serde(skip)]
    pub bridge: Option<BridgeAccess>,
}

impl Config {
    /// Returns the bridge gate cookie header to send to `url`, only for the
    /// exact bridge origin this process started.
    pub fn bridge_cookie_for_url(&self, url: &str) -> Option<&str> {
        let bridge = self.bridge.as_ref()?;
        same_origin(url, &bridge.origin).then_some(bridge.gate_cookie.as_str())
    }

    /// Returns the Space origin to show a person, preferring the canonical
    /// peer origin over the ephemeral local bridge.
    pub fn display_space_url(&self) -> &str {
        self.bridge
            .as_ref()
            .map_or(self.space_url.as_str(), |bridge| {
                bridge.peer_origin.as_str()
            })
    }

    /// Adds the bridge origin and gate cookie to a Bot shell's environment.
    ///
    /// The Space hands the Bot's shell the origin this daemon reported, which
    /// is the bridge for a direct pairing; the shell needs the gate cookie to
    /// reach it. The cookie stays in the shell's environment rather than its
    /// command line.
    pub fn apply_bridge_env(&self, env: &mut Vec<(String, String)>) {
        let Some(bridge) = &self.bridge else {
            return;
        };
        env.retain(|(key, _)| key != BRIDGE_ORIGIN_ENV && key != BRIDGE_GATE_ENV);
        env.push((BRIDGE_ORIGIN_ENV.to_owned(), bridge.origin.clone()));
        env.push((BRIDGE_GATE_ENV.to_owned(), bridge.gate_cookie.clone()));
    }

    /// Reads the identity, token, origin, and mount a worker container gets.
    pub fn from_worker_env() -> Result<Self> {
        Self::from_worker_env_from_lookup(|name| std::env::var_os(name))
    }

    fn from_worker_env_from_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self> {
        let mut required_var = |name: &str| -> Result<String> {
            let value = lookup(name).with_context(|| format!("{name} is not set"))?;
            value
                .into_string()
                .map_err(|_| anyhow::anyhow!("{name} is not valid UTF-8"))
        };
        let space_url = normalized_worker_url(&required_var("NEHA_WORKER_SPACE_URL")?)
            .context("NEHA_WORKER_SPACE_URL is not usable")?;
        let computer = required_var("NEHA_WORKER_COMPUTER")?;
        let token = required_var("NEHA_WORKER_TOKEN")?;
        let max_background_processes = worker_max_background_processes_from_lookup(&mut lookup)?;
        let workspace = worker_workspace_from_lookup(&mut lookup);
        if token.trim().is_empty() {
            bail!("NEHA_WORKER_TOKEN is empty");
        }
        computer
            .parse::<neha::id::Id>()
            .context("NEHA_WORKER_COMPUTER is not an identifier")?;
        std::fs::create_dir_all(&workspace)
            .with_context(|| format!("cannot create {}", workspace.display()))?;
        // A Hosted Computer keeps one directory beside every Bot's own for
        // files more than one Bot uses. The worker cannot see the Computer's
        // sharing, so it prepares the directory for every Hosted volume as a
        // harmless default; a stray file with the name must not stop the
        // daemon from starting.
        let _ = std::fs::create_dir_all(workspace.join("shared"));
        let workspace = std::fs::canonicalize(&workspace)
            .with_context(|| format!("cannot resolve {}", workspace.display()))?;
        // A worker may reach its Space over a private deployment address, so
        // its URL is not held to the Local Computer pairing rules; the key is
        // only an identity for logs.
        let space_key = space_key_of(&space_url);

        Ok(Self {
            space_key,
            space_url,
            computer,
            token,
            workspace,
            max_background_processes,
            trust_space_builds: false,
            direct: None,
            bridge: None,
        })
    }

    /// Returns a copy with its Space URL and key canonicalized.
    pub fn normalized(mut self) -> Result<Self> {
        self.space_url = normalized_any_space_url(&self.space_url)
            .context("the saved Space URL is not usable; run `neha computer pair` again")?;
        self.space_key = space_key_of(&self.space_url);
        Ok(self)
    }
}

/// Returns the default Computer-wide background session limit.
fn default_max_background_processes() -> usize {
    DEFAULT_MAX_BACKGROUND_PER_COMPUTER
}

/// Returns whether a limit equals the default, so a saved pairing keeps its
/// existing JSON shape until the owner sets another value.
fn is_default_max_background_processes(limit: &usize) -> bool {
    *limit == default_max_background_processes()
}

/// Parses one `NEHA_MAX_BACKGROUND_PROCESSES` value.
fn parse_max_background_processes(value: &str) -> Result<usize> {
    let limit: usize = value.trim().parse().with_context(|| {
        format!("{MAX_BACKGROUND_PROCESSES_ENV} must be a positive whole number")
    })?;
    if limit == 0 {
        bail!("{MAX_BACKGROUND_PROCESSES_ENV} must be at least 1");
    }
    Ok(limit)
}

/// Reads the Computer-wide background session limit from a worker's
/// environment, defaulting when the variable is absent.
fn worker_max_background_processes_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<usize> {
    let Some(value) = lookup(MAX_BACKGROUND_PROCESSES_ENV) else {
        return Ok(default_max_background_processes());
    };
    let value = value
        .to_str()
        .with_context(|| format!("{MAX_BACKGROUND_PROCESSES_ENV} is not valid UTF-8"))?;
    parse_max_background_processes(value)
}

/// Reads the Hosted Worker's working directory from `NEHA_WORKER_WORKING_DIR`,
/// falling back to the legacy `NEHA_WORKER_WORKSPACE` variable or `/workspace`.
fn worker_workspace_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    if let Some(value) = lookup("NEHA_WORKER_WORKING_DIR").filter(|value| !value.is_empty()) {
        return PathBuf::from(value);
    }
    if let Some(value) = lookup("NEHA_WORKER_WORKSPACE").filter(|value| !value.is_empty()) {
        tracing::warn!(
            legacy_env = "NEHA_WORKER_WORKSPACE",
            canonical_env = "NEHA_WORKER_WORKING_DIR",
            "deprecated environment variable is set; migrate to NEHA_WORKER_WORKING_DIR"
        );
        return PathBuf::from(value);
    }
    PathBuf::from("/workspace")
}

/// Returns a worker Space URL without a trailing slash.
///
/// Unlike a Local Computer's loopback-only pairing, a worker container reaches
/// the Space over the deployment's public origin; credentials in the URL are
/// still refused because the origin is logged.
pub fn normalized_worker_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        bail!("the Space URL is empty");
    }
    let parsed =
        reqwest::Url::parse(url).context("the Space URL must be an absolute http(s) URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("the Space URL must start with http:// or https://");
    }
    if parsed.host_str().is_none() {
        bail!("the Space URL has no host");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("the Space URL must not carry credentials");
    }

    Ok(url.to_owned())
}

/// Returns a Space origin without a trailing slash, refusing a non-loopback one.
///
/// The local ticket and the saved CLI session both describe a Space on this
/// machine. Sending either to anything else would hand a secret to another
/// origin, so this path names the allowed hosts.
pub fn normalized_space_url(url: &str) -> Result<String> {
    let parsed = parsed_space_origin(url)?;
    let host = parsed
        .host_str()
        .map(str::to_owned)
        .context("the Space URL has no host")?;
    if !is_loopback_host(&host) {
        bail!(
            "this pairing path uses a Space on this machine: \
             the Space URL must use 127.0.0.1, ::1, or localhost, not {host}"
        );
    }

    Ok(parsed.origin().ascii_serialization())
}

/// Returns a Space origin, allowing one reached over the network.
///
/// A remote Space must use https: the machine sends its pairing token and its
/// daemon credential there, and only the system's certificate store is trusted.
pub fn normalized_any_space_url(url: &str) -> Result<String> {
    let parsed = parsed_space_origin(url)?;
    let host = parsed
        .host_str()
        .map(str::to_owned)
        .context("the Space URL has no host")?;
    if parsed.scheme() == "http" && !is_loopback_host(&host) {
        bail!("a Space reached over the network must use https, not http");
    }

    Ok(parsed.origin().ascii_serialization())
}

/// Parses one Space origin, leaving the scheme's trust rule to the caller.
fn parsed_space_origin(url: &str) -> Result<reqwest::Url> {
    let value = url.trim().trim_end_matches('/');
    if value.is_empty() {
        bail!("the Space URL is empty");
    }
    let parsed =
        reqwest::Url::parse(value).context("the Space URL must be an absolute http(s) URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("the Space URL must start with http:// or https://");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("the Space URL must not carry credentials");
    }
    if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("the Space URL must be an origin with no path, query, or fragment");
    }

    Ok(parsed)
}

/// Returns whether a Space origin is the Space on this machine.
pub fn is_loopback_space_url(origin: &str) -> bool {
    reqwest::Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| is_loopback_host(&host))
}

/// Returns the hostname and port when `url` addresses a `*.localhost` host.
///
/// RFC 6761 reserves `*.localhost` for this machine, but OS DNS resolvers on
/// Windows (especially with VPNs or custom DNS) do not always resolve
/// subdomains of `localhost`. Pinning the host to loopback preserves the
/// canonical `Host` header (and TLS SNI) without relying on system DNS.
pub fn localhost_subdomain_target(url: &str) -> Option<(String, u16)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    let host = parsed.host_str()?;
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    let lower = trimmed.to_ascii_lowercase();
    let prefix = lower.strip_suffix(".localhost")?;
    if prefix.is_empty() || prefix.split('.').any(str::is_empty) {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    Some((host.to_owned(), port))
}

/// Pins a `*.localhost` target URL to loopback and bypasses system proxies.
///
/// Non-`*.localhost` URLs keep the builder's existing DNS and proxy behavior.
pub fn resolve_localhost_subdomain(
    builder: reqwest::ClientBuilder,
    url: &str,
) -> reqwest::ClientBuilder {
    let Some((host, port)) = localhost_subdomain_target(url) else {
        return builder;
    };
    let addrs = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ];
    builder.no_proxy().resolve_to_addrs(&host, &addrs)
}

/// Returns whether a host names this machine's loopback.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    // RFC 6761 reserves `.localhost` for this machine; the multi-Space
    // development example opens `work.localhost` over http.
    host == "127.0.0.1" || host == "::1" || host == "localhost" || host.ends_with(".localhost")
}

/// Returns whether two URLs name the same web origin.
///
/// WebSocket schemes map to their HTTP equivalents so a `ws://` channel URL
/// matches the `http://` bridge origin it dials. A missing or malformed URL
/// never matches.
pub fn same_origin(left: &str, right: &str) -> bool {
    fn parts(url: &str) -> Option<(String, String, Option<u16>)> {
        let parsed = reqwest::Url::parse(url).ok()?;
        let scheme = match parsed.scheme() {
            "ws" => "http",
            "wss" => "https",
            other => other,
        };
        Some((
            scheme.to_owned(),
            parsed.host_str()?.to_owned(),
            parsed.port_or_known_default(),
        ))
    }
    parts(left).is_some_and(|left| parts(right) == Some(left))
}

/// Returns the stable identity of one Space in a machine's pairing table.
///
/// A Local Space's browser hostname, `http://neha-<hash>.localhost:<port>`,
/// keeps its identity across the random port a restart picks; every other
/// origin keeps its scheme, host, and port, because two ports are two Spaces.
pub fn space_key_of(space_url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(space_url) else {
        return space_url.to_owned();
    };
    let Some(host) = parsed.host_str() else {
        return space_url.to_owned();
    };
    if parsed.scheme() == "http" && is_browser_host(host) {
        return format!("http://{host}");
    }

    space_url.to_owned()
}

/// Returns whether a host is a Local Space's own browser hostname.
///
/// The Space generates `neha-<16 lowercase hex>.localhost` from its home
/// directory, so that exact shape belongs to one Space start after another and
/// the port is not part of its identity. A hand-made name such as
/// `neha-dev.localhost` is an ordinary host: its ports are separate Spaces.
fn is_browser_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let Some((local, domain)) = host.split_once('.') else {
        return false;
    };
    let Some(hash) = local.strip_prefix("neha-") else {
        return false;
    };

    domain == "localhost"
        && hash.len() == 16
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Returns the stable key for a saved pairing record.
pub fn space_key_for(space_url: &str) -> Result<String> {
    let normalized = normalized_any_space_url(space_url)?;
    Ok(space_key_of(&normalized))
}

/// Reads a Workspace as an absolute path with no parent component.
pub fn usable_workspace(workspace: &Path) -> bool {
    workspace.is_absolute()
        && !workspace
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
}

/// Returns the configuration directory that holds this machine's Neha files.
#[cfg(windows)]
pub fn config_directory() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from) {
        return Ok(path);
    }
    let Some(base) = windows_config_base() else {
        bail!(
            "LOCALAPPDATA is not set; set NEHA_COMPUTER_HOME to the directory that holds this machine's Neha files"
        );
    };

    Ok(base.join("Neha").join("computer"))
}

/// Returns the configuration directory that holds this machine's Neha files.
#[cfg(not(windows))]
pub fn config_directory() -> Result<PathBuf> {
    config_directory_from(
        std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Returns the per-user base directory Windows uses for Neha state.
#[cfg(windows)]
fn windows_config_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
}

/// Returns the configuration directory from the variables that may name it.
///
/// `NEHA_COMPUTER_HOME` wins outright; otherwise the platform's per-user
/// configuration directory holds `neha`. A relative `XDG_CONFIG_HOME` is
/// ignored, as the XDG base directory specification requires.
pub fn config_directory_from(
    computer_home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Result<PathBuf> {
    if let Some(path) = computer_home {
        return Ok(path);
    }
    let Some(directory) = standard_config_directory(xdg_config_home, user_home) else {
        bail!(
            "HOME is not set; set NEHA_COMPUTER_HOME to the directory that holds this machine's Neha files"
        );
    };

    Ok(directory)
}

/// Returns the per-user configuration directory the CLI and the Space share.
///
/// `NEHA_COMPUTER_HOME` does not move it: the Space writes its ticket there and
/// the CLI keeps its session credential there.
#[cfg(windows)]
pub fn standard_config_directory(
    _xdg_config_home: Option<PathBuf>,
    _user_home: Option<PathBuf>,
) -> Option<PathBuf> {
    windows_config_base().map(|base| base.join("Neha"))
}

/// Returns the per-user configuration directory the CLI and the Space share.
///
/// `NEHA_COMPUTER_HOME` does not move it: the Space writes its ticket there and
/// the CLI keeps its session credential there.
#[cfg(not(windows))]
pub fn standard_config_directory(
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Option<PathBuf> {
    xdg_config_home
        .filter(|path| path.is_absolute())
        .or_else(|| user_home.map(|home| home.join(".config")))
        .map(|base| base.join("neha"))
}

#[cfg(test)]
mod tests {
    use super::{
        BRIDGE_GATE_ENV, BRIDGE_ORIGIN_ENV, BotBridge, BridgeAccess, Config, DirectTarget,
        localhost_subdomain_target, normalized_any_space_url, normalized_space_url,
        normalized_worker_url, resolve_localhost_subdomain, same_origin, space_key_of,
    };

    fn direct_target() -> DirectTarget {
        DirectTarget {
            endpoint_id: "endpoint".to_owned(),
            hints: vec!["192.0.2.7:4433".to_owned()],
            relay_url: Some("https://relay.example.com".to_owned()),
            ca_sha256: Some("aa".repeat(32)),
            qad_port: Some(7842),
            relay_token: Some("relay-secret".to_owned()),
            cookie_name: Some("neha_session".to_owned()),
            space_id: Some("space-id".to_owned()),
            space_address: Some("alpha".to_owned()),
            space_name: Some("Alpha".to_owned()),
        }
    }

    fn direct_config() -> Config {
        Config {
            space_key: "https://peer.p2p.neha.invalid".to_owned(),
            space_url: "https://peer.p2p.neha.invalid".to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: "machine-token".to_owned(),
            workspace: std::path::PathBuf::from("/workspaces/direct"),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: Some(direct_target()),
            bridge: Some(BridgeAccess {
                origin: "http://neha-peer-0123456789abcdef.localhost:54321".to_owned(),
                gate_cookie: "_neha_bridge_gate=gate-secret".to_owned(),
                peer_origin: "https://peer.p2p.neha.invalid".to_owned(),
            }),
        }
    }

    #[test]
    fn the_local_space_build_trust_opt_in_round_trips_and_defaults_to_false() {
        let mut config = direct_config();
        config.trust_space_builds = true;
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["trust_space_builds"], true);
        let restored: Config = serde_json::from_value(saved.clone()).unwrap();
        assert!(restored.trust_space_builds);

        let mut old = saved;
        old.as_object_mut().unwrap().remove("trust_space_builds");
        let restored: Config = serde_json::from_value(old).unwrap();
        assert!(!restored.trust_space_builds);
        config.trust_space_builds = false;
        assert!(
            serde_json::to_value(config)
                .unwrap()
                .get("trust_space_builds")
                .is_none()
        );
    }

    #[test]
    fn a_direct_config_round_trips_its_target_but_never_its_bridge() {
        let config = direct_config();
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["direct"]["endpoint_id"], "endpoint");
        assert_eq!(saved["direct"]["relay_token"], "relay-secret");
        assert!(saved.get("bridge").is_none(), "{saved}");

        let loaded: Config = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.direct, config.direct);
        assert_eq!(loaded.bridge, None);
        assert_eq!(loaded.direct, Some(direct_target()));

        // A pairing saved before direct access has no target and still reads.
        let legacy: Config = serde_json::from_value(serde_json::json!({
            "space_key": "https://space.example.com",
            "space_url": "https://space.example.com",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "machine-token",
            "workspace": "/workspaces/legacy",
        }))
        .unwrap();
        assert_eq!(legacy.direct, None);
        assert_eq!(legacy.bridge, None);
    }

    #[test]
    fn a_bridge_cookie_is_only_offered_to_the_exact_bridge_origin() {
        let config = direct_config();
        let bridge = "http://neha-peer-0123456789abcdef.localhost:54321";
        assert_eq!(
            config.bridge_cookie_for_url(bridge),
            Some("_neha_bridge_gate=gate-secret")
        );
        assert_eq!(
            config.bridge_cookie_for_url(&format!("{bridge}/api/computer/socket")),
            Some("_neha_bridge_gate=gate-secret")
        );
        // A channel URL presents the WebSocket spelling of the same origin.
        assert_eq!(
            config.bridge_cookie_for_url(
                "ws://neha-peer-0123456789abcdef.localhost:54321/api/computer/socket"
            ),
            Some("_neha_bridge_gate=gate-secret")
        );
        assert_eq!(
            config.bridge_cookie_for_url(
                "ws://neha-peer-0123456789abcdef.localhost:54322/api/computer/socket"
            ),
            None
        );
        for other in [
            "https://peer.p2p.neha.invalid",
            "https://space.example.com",
            "http://127.0.0.1:54321",
            "http://another.localhost:54321",
            "https://neha-peer-0123456789abcdef.localhost:54321",
        ] {
            assert_eq!(config.bridge_cookie_for_url(other), None, "{other}");
        }
        // Without a bridge in this process no origin receives a cookie.
        let plain = Config {
            bridge: None,
            ..direct_config()
        };
        assert_eq!(plain.bridge_cookie_for_url(bridge), None);
        // The canonical peer origin is shown instead of the ephemeral bridge.
        assert_eq!(config.display_space_url(), "https://peer.p2p.neha.invalid");
        assert_eq!(plain.display_space_url(), "https://peer.p2p.neha.invalid");
        assert_eq!(config.bridge.as_ref().unwrap().origin, bridge);
    }

    #[test]
    fn a_bot_shell_environment_carries_the_bridge_only_when_one_runs() {
        let config = direct_config();
        let mut env = vec![
            ("NEHA_SPACE_URL".to_owned(), "http://space".to_owned()),
            (BRIDGE_ORIGIN_ENV.to_owned(), "http://stale".to_owned()),
            (BRIDGE_GATE_ENV.to_owned(), "stale".to_owned()),
        ];
        config.apply_bridge_env(&mut env);
        let origin: Vec<_> = env
            .iter()
            .filter(|(key, _)| key == BRIDGE_ORIGIN_ENV)
            .collect();
        let gate: Vec<_> = env
            .iter()
            .filter(|(key, _)| key == BRIDGE_GATE_ENV)
            .collect();
        assert_eq!(
            origin,
            [&(
                BRIDGE_ORIGIN_ENV.to_owned(),
                "http://neha-peer-0123456789abcdef.localhost:54321".to_owned()
            )]
        );
        assert_eq!(
            gate,
            [&(
                BRIDGE_GATE_ENV.to_owned(),
                "_neha_bridge_gate=gate-secret".to_owned()
            )]
        );
        assert!(
            env.iter()
                .any(|(key, value)| key == "NEHA_SPACE_URL" && value == "http://space")
        );

        let plain = Config {
            bridge: None,
            ..direct_config()
        };
        let mut env = vec![("NEHA_SPACE_URL".to_owned(), "http://space".to_owned())];
        plain.apply_bridge_env(&mut env);
        assert_eq!(
            env,
            [("NEHA_SPACE_URL".to_owned(), "http://space".to_owned())]
        );
    }

    #[test]
    fn same_origin_maps_websocket_schemes_and_rejects_other_hosts() {
        assert!(same_origin(
            "ws://neha-peer-0123456789abcdef.localhost:54321/socket",
            "http://neha-peer-0123456789abcdef.localhost:54321"
        ));
        assert!(same_origin(
            "wss://space.example.com/socket",
            "https://space.example.com"
        ));
        assert!(!same_origin(
            "ws://space.example.com/socket",
            "https://space.example.com"
        ));
        assert!(!same_origin(
            "https://space.example.com",
            "https://space.example.com:8443"
        ));
        assert!(!same_origin("not a url", "https://space.example.com"));
        assert!(!same_origin("https://space.example.com", "not a url"));
    }

    #[test]
    fn a_bot_bridge_cookie_is_only_offered_to_its_bridge_origin() {
        let bridge = BotBridge::new(
            "http://neha-peer-0123456789abcdef.localhost:54321",
            "_neha_bridge_gate=gate-secret",
        );
        assert_eq!(
            bridge
                .cookie_for_url("http://neha-peer-0123456789abcdef.localhost:54321/api/bot/files"),
            Some("_neha_bridge_gate=gate-secret")
        );
        assert_eq!(
            bridge.cookie_for_url(
                "ws://neha-peer-0123456789abcdef.localhost:54321/api/computer/socket"
            ),
            Some("_neha_bridge_gate=gate-secret")
        );
        for other in [
            "https://peer.p2p.neha.invalid/api/bot/files",
            "http://127.0.0.1:54321/api/bot/files",
            "http://neha-peer-0123456789abcdef.localhost:54322/api/bot/files",
            "https://neha-peer-0123456789abcdef.localhost:54321/api/bot/files",
        ] {
            assert_eq!(bridge.cookie_for_url(other), None, "{other}");
        }
        let debug = format!("{bridge:?}");
        assert!(!debug.contains("gate-secret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn direct_secrets_are_redacted_from_debug_output() {
        let config = direct_config();
        let debug = format!("{config:?}");
        assert!(!debug.contains("gate-secret"), "{debug}");
        assert!(!debug.contains("relay-secret"), "{debug}");
        assert!(!debug.contains(&"aa".repeat(32)), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn a_worker_url_keeps_its_deployment_origin() {
        assert_eq!(
            normalized_worker_url("https://space.example.com/").unwrap(),
            "https://space.example.com"
        );
        assert!(normalized_worker_url("ftp://space.example.com").is_err());
        assert!(normalized_worker_url("https://user:pass@space.example.com").is_err());
    }

    #[test]
    fn a_network_space_must_use_https_and_an_origin() {
        assert_eq!(
            normalized_any_space_url("https://space.example.com").unwrap(),
            "https://space.example.com"
        );
        assert!(normalized_any_space_url("http://space.example.com").is_err());
        assert!(normalized_any_space_url("https://space.example.com/path").is_err());
        assert_eq!(
            normalized_any_space_url("http://127.0.0.1:7337/").unwrap(),
            "http://127.0.0.1:7337"
        );
    }

    #[test]
    fn a_pairing_url_names_a_loopback_origin_without_a_port_change() {
        assert_eq!(
            normalized_space_url(" http://localhost:7337/ ").unwrap(),
            "http://localhost:7337"
        );
        assert!(normalized_space_url("https://space.example.com").is_err());
        assert!(normalized_space_url("").is_err());
    }

    #[test]
    fn a_browser_host_keeps_its_identity_across_ports() {
        assert_eq!(
            space_key_of("http://neha-0123456789abcdef.localhost:8123"),
            "http://neha-0123456789abcdef.localhost"
        );
        assert_eq!(
            space_key_of("http://neha-dev.localhost:8123"),
            "http://neha-dev.localhost:8123"
        );
        assert_eq!(
            space_key_of("https://space.example.com:8443"),
            "https://space.example.com:8443"
        );
    }

    #[test]
    fn localhost_subdomains_resolve_to_their_host_and_port() {
        assert_eq!(
            localhost_subdomain_target(
                "http://neha-0123456789abcdef.localhost:7337/api/computer/pair"
            ),
            Some(("neha-0123456789abcdef.localhost".to_owned(), 7337))
        );
        assert_eq!(
            localhost_subdomain_target(
                "ws://neha-0123456789abcdef.localhost:8123/api/computer/socket"
            ),
            Some(("neha-0123456789abcdef.localhost".to_owned(), 8123))
        );
        assert_eq!(
            localhost_subdomain_target("wss://Neha-Dev.Localhost./api/socket"),
            Some(("neha-dev.localhost.".to_owned(), 443))
        );
        assert_eq!(
            localhost_subdomain_target("http://work.localhost/api/me"),
            Some(("work.localhost".to_owned(), 80))
        );
        assert_eq!(localhost_subdomain_target("http://localhost:7337"), None);
        assert_eq!(localhost_subdomain_target("http://127.0.0.1:7337"), None);
        assert_eq!(
            localhost_subdomain_target("https://space.example.com"),
            None
        );
        assert_eq!(localhost_subdomain_target("http://notlocalhost:7337"), None);
        assert_eq!(localhost_subdomain_target("http://..localhost:7337"), None);
        assert_eq!(localhost_subdomain_target("http://.a.localhost:7337"), None);
        assert_eq!(localhost_subdomain_target("http://a..localhost:7337"), None);
        assert_eq!(
            localhost_subdomain_target("http://a.localhost..:7337"),
            None
        );
        assert_eq!(localhost_subdomain_target("ftp://a.localhost/file"), None);
    }

    #[tokio::test]
    async fn resolve_localhost_subdomain_reaches_loopback_and_preserves_host() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 2048];
            let read = stream.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            request
        });

        let url = format!("http://neha-0123456789abcdef.localhost:{port}/ping");
        let response = resolve_localhost_subdomain(reqwest::Client::builder(), &url)
            .build()
            .unwrap()
            .get(&url)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let raw_request = server.await.unwrap();
        let expected_host = format!("host: neha-0123456789abcdef.localhost:{port}");
        assert!(
            raw_request.to_ascii_lowercase().contains(&expected_host),
            "expected `{expected_host}` in request:\n{raw_request}"
        );
    }

    #[test]
    fn worker_workspace_falls_back_to_legacy_env() {
        let lookup = |pairs: &[(&str, &str)]| {
            super::worker_workspace_from_lookup(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            })
        };
        assert_eq!(
            lookup(&[("NEHA_WORKER_WORKSPACE", "/legacy/work")]),
            std::path::PathBuf::from("/legacy/work")
        );
        assert_eq!(
            lookup(&[
                ("NEHA_WORKER_WORKING_DIR", "/new/work"),
                ("NEHA_WORKER_WORKSPACE", "/legacy/work"),
            ]),
            std::path::PathBuf::from("/new/work")
        );
        assert_eq!(lookup(&[]), std::path::PathBuf::from("/workspace"));
    }

    #[test]
    fn worker_max_background_processes_defaults_and_rejects_zero_or_invalid() {
        let lookup = |pairs: &[(&str, &str)]| {
            super::worker_max_background_processes_from_lookup(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            })
        };
        assert_eq!(
            lookup(&[]).unwrap(),
            super::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );
        assert_eq!(
            lookup(&[("NEHA_MAX_BACKGROUND_PROCESSES", "7")]).unwrap(),
            7
        );
        assert_eq!(
            lookup(&[("NEHA_MAX_BACKGROUND_PROCESSES", " 1 ")]).unwrap(),
            1
        );
        for unusable in ["", "0", "-1", "many", "1.5"] {
            assert!(
                lookup(&[("NEHA_MAX_BACKGROUND_PROCESSES", unusable)]).is_err(),
                "{unusable:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn worker_env_reads_max_background_processes() {
        let directory = tempfile::tempdir().unwrap();
        let working_dir = directory.path().to_string_lossy().into_owned();
        let load = |max_bg: Option<&str>| {
            let mut vars = vec![
                ("NEHA_WORKER_SPACE_URL", "https://space.example.com"),
                (
                    "NEHA_WORKER_COMPUTER",
                    "01890a5d-ac96-774b-bcce-b302099a8057",
                ),
                ("NEHA_WORKER_TOKEN", "machine-token"),
                ("NEHA_WORKER_WORKING_DIR", working_dir.as_str()),
            ];
            if let Some(value) = max_bg {
                vars.push(("NEHA_MAX_BACKGROUND_PROCESSES", value));
            }
            Config::from_worker_env_from_lookup(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            })
        };

        let config = load(None).expect("the worker config loads");
        assert_eq!(
            config.max_background_processes,
            super::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );

        let config = load(Some("7")).expect("the worker config loads");
        assert_eq!(config.max_background_processes, 7);

        for unusable in ["0", "-1", "many"] {
            assert!(
                load(Some(unusable)).is_err(),
                "{unusable:?} must be refused"
            );
        }
    }

    #[test]
    fn a_saved_configuration_omits_the_default_background_limit() {
        let config = direct_config();
        let saved = serde_json::to_value(&config).unwrap();
        assert!(saved.get("max_background_processes").is_none(), "{saved}");

        let mut custom = config;
        custom.max_background_processes = 6;
        let saved = serde_json::to_value(&custom).unwrap();
        assert_eq!(saved["max_background_processes"], 6);
        let restored: Config = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.max_background_processes, 6);

        let legacy: Config = serde_json::from_value(serde_json::json!({
            "space_key": "https://space.example.com",
            "space_url": "https://space.example.com",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "machine-token",
            "workspace": "/workspaces/legacy",
        }))
        .unwrap();
        assert_eq!(
            legacy.max_background_processes,
            super::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
        );
    }
}
