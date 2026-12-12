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

/// What a paired machine remembers about one Space, or what a worker container
/// is started with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The stable identity of this Space in the machine's pairing table.
    ///
    /// A Local Space reached through its own browser hostname keeps
    /// `http://neha-<hash>.localhost` without the port that changes at every
    /// start; every other Space keeps its whole origin. A version 1 pairing
    /// predates the key, so a missing one is derived from `space_url` on read.
    #[serde(default)]
    pub space_key: String,
    /// The Space's base URL.
    pub space_url: String,
    /// The Computer this machine is.
    pub computer: String,
    /// The token the Space admits this machine with.
    pub token: String,
    /// The directory that holds one folder per Bot.
    pub workspace: PathBuf,
}

impl Config {
    /// Reads the identity, token, origin, and mount a worker container gets.
    pub fn from_worker_env() -> Result<Self> {
        let space_url = normalized_worker_url(
            &std::env::var("NEHA_WORKER_SPACE_URL").context("NEHA_WORKER_SPACE_URL is not set")?,
        )
        .context("NEHA_WORKER_SPACE_URL is not usable")?;
        let computer =
            std::env::var("NEHA_WORKER_COMPUTER").context("NEHA_WORKER_COMPUTER is not set")?;
        let token = std::env::var("NEHA_WORKER_TOKEN").context("NEHA_WORKER_TOKEN is not set")?;
        let workspace = std::env::var_os("NEHA_WORKER_WORKSPACE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/workspace"));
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
        localhost_subdomain_target, normalized_any_space_url, normalized_space_url,
        normalized_worker_url, resolve_localhost_subdomain, space_key_of,
    };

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
}
