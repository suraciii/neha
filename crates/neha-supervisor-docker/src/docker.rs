//! The Docker Engine API client.
//!
//! The Supervisor owns the Docker socket: the Space never talks to Docker
//! directly. Requests are the `(method, path, JSON)` triple the Supervisor
//! tests inject, so the lifecycle logic can run against a recorded engine.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::BoxFuture;
use reqwest::redirect::Policy;
use serde_json::Value;

use crate::config::{API_VERSION, MINIMUM_API_VERSION};

/// The HTTP methods the Supervisor uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DockerMethod {
    /// Read one resource.
    Get,
    /// Create or change one resource.
    Post,
    /// Remove one resource.
    Delete,
}

impl DockerMethod {
    /// The method as the Docker API spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// One request to the Docker Engine API.
///
/// `path` is unversioned and starts with `/`. The client adds the API version
/// prefix, so a request reads like the path a person sees in Docker's
/// documentation.
#[derive(Clone, Debug)]
pub struct DockerRequest {
    /// The HTTP method.
    pub method: DockerMethod,
    /// The unversioned path and query.
    pub path: String,
    /// The JSON body, when the request carries one.
    pub body: Option<Value>,
}

impl DockerRequest {
    /// Builds a request with no body.
    #[must_use]
    pub fn new(method: DockerMethod, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            body: None,
        }
    }

    /// Builds a `GET`.
    #[must_use]
    pub fn get(path: impl Into<String>) -> Self {
        Self::new(DockerMethod::Get, path)
    }

    /// Builds a `POST`.
    #[must_use]
    pub fn post(path: impl Into<String>) -> Self {
        Self::new(DockerMethod::Post, path)
    }

    /// Builds a `DELETE`.
    #[must_use]
    pub fn delete(path: impl Into<String>) -> Self {
        Self::new(DockerMethod::Delete, path)
    }

    /// Attaches a JSON body.
    #[must_use]
    pub fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
}

/// One failed Docker request.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct DockerError {
    message: String,
    status: Option<u16>,
}

impl DockerError {
    /// Builds the failure for an HTTP error answer.
    #[must_use]
    pub fn http(request: &DockerRequest, status: u16, detail: &str) -> Self {
        let detail = detail.trim();
        let message = if detail.is_empty() {
            format!(
                "Docker {} {}: HTTP {status}",
                request.method.as_str(),
                request.path
            )
        } else {
            format!(
                "Docker {} {}: HTTP {status} {detail}",
                request.method.as_str(),
                request.path
            )
        };
        Self {
            message,
            status: Some(status),
        }
    }

    /// Builds a failure that did not reach an HTTP answer.
    #[must_use]
    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
        }
    }

    /// Returns the HTTP status, when Docker answered one.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Whether Docker answered that the resource does not exist.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }
}

/// The Docker Engine API as the Supervisor uses it.
///
/// The trait is the injection point for the lifecycle tests: a fake answers
/// the same `(method, path, JSON)` requests and records them.
pub trait Docker: Send + Sync {
    /// Sends one request and returns its JSON answer.
    fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>>;
}

/// Where the Docker daemon listens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DockerHost {
    /// A Unix domain socket.
    Unix(PathBuf),
    /// An HTTP or HTTPS endpoint.
    Http(String),
}

impl DockerHost {
    /// Parses a `DOCKER_HOST` value.
    pub fn parse(value: &str) -> Result<Self, DockerError> {
        let value = value.trim();
        if let Some(path) = value.strip_prefix("unix://") {
            if path.is_empty() {
                return Err(DockerError::transport(
                    "DOCKER_HOST names an empty unix socket path",
                ));
            }
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        if value.starts_with("http://") || value.starts_with("https://") {
            let url = reqwest::Url::parse(value).map_err(|error| {
                DockerError::transport(format!("DOCKER_HOST is not a URL: {error}"))
            })?;
            if url.host_str().is_none() {
                return Err(DockerError::transport("DOCKER_HOST names no host"));
            }
            if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
                return Err(DockerError::transport(
                    "DOCKER_HOST must be an origin with no path or query",
                ));
            }
            return Ok(Self::Http(value.trim_end_matches('/').to_owned()));
        }
        Err(DockerError::transport(format!(
            "DOCKER_HOST {value:?} is not a unix:// or http:// endpoint"
        )))
    }

    /// The endpoints probed when `DOCKER_HOST` is unset, in order.
    ///
    /// Docker Desktop, OrbStack, Colima, and Rancher Desktop each leave their
    /// socket in a different place. The first that answers `/version` wins.
    #[must_use]
    pub fn well_known(home: Option<&Path>) -> Vec<Self> {
        let mut hosts = vec![Self::Unix(PathBuf::from("/var/run/docker.sock"))];
        let Some(home) = home else {
            return hosts;
        };
        for relative in [
            ".orbstack/run/docker.sock",
            ".colima/default/docker.sock",
            ".rd/docker.sock",
        ] {
            hosts.push(Self::Unix(home.join(relative)));
        }
        hosts
    }

    /// The endpoints one startup may use, in order.
    ///
    /// An explicit `DOCKER_HOST` is authoritative: it names the engine the
    /// operator chose, and falling back to another daemon would manage
    /// containers on a machine the Space did not ask for. Without it the
    /// well-known sockets are probed in order.
    pub fn candidates(env: Option<&str>, home: Option<&Path>) -> Result<Vec<Self>, DockerError> {
        match env.map(str::trim).filter(|value| !value.is_empty()) {
            Some(value) => Ok(vec![Self::parse(value)?]),
            None => Ok(Self::well_known(home)),
        }
    }

    /// A short label for a startup error.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Unix(path) => path.display().to_string(),
            Self::Http(origin) => origin.clone(),
        }
    }
}

/// The daemon's version answer.
#[derive(Clone, Debug)]
pub struct DaemonVersion {
    /// The API version, such as `1.45`.
    pub api_version: String,
    /// The engine version, when the daemon reported one.
    pub version: Option<String>,
}

impl DaemonVersion {
    /// Reads the fields the Supervisor checks from `GET /version`.
    pub fn parse(value: &Value) -> Result<Self, DockerError> {
        let Some(api_version) = value.get("ApiVersion").and_then(Value::as_str) else {
            return Err(DockerError::transport(
                "Docker returned no version information",
            ));
        };
        Ok(Self {
            api_version: api_version.to_owned(),
            version: value
                .get("Version")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Refuses a daemon older than the contract requires.
    pub fn require_supported(&self) -> Result<(), String> {
        if api_version_at_least(&self.api_version) {
            return Ok(());
        }
        Err(format!(
            "Docker API {} is older than {}.{}. The local Supervisor mounts each Computer's Workspace from a named volume and refuses to start against an older engine; upgrade Docker Desktop, OrbStack, Colima, or Docker Engine (26.0 or newer) and try again.",
            self.api_version, MINIMUM_API_VERSION.0, MINIMUM_API_VERSION.1
        ))
    }
}

/// Whether a Docker `ApiVersion` reaches the minimum contract version.
///
/// The daemon reports `major.minor`; any other shape is unknown and refused.
#[must_use]
pub fn api_version_at_least(value: &str) -> bool {
    let value = value.trim();
    let mut parts = value.split('.');
    let (Some(major), Some(minor), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if !major.bytes().all(|byte| byte.is_ascii_digit())
        || !minor.bytes().all(|byte| byte.is_ascii_digit())
        || major.is_empty()
        || minor.is_empty()
    {
        return false;
    }
    match (major.parse::<u32>(), minor.parse::<u32>()) {
        (Ok(major), Ok(minor)) => (major, minor) >= MINIMUM_API_VERSION,
        _ => false,
    }
}

/// The Docker client for one endpoint.
pub struct HttpDocker {
    client: reqwest::Client,
    origin: String,
    api_version: String,
}

/// The timeout one control request may take.
///
/// A container start and a Workspace cleanup both finish well inside this; a
/// hung daemon fails the request instead of wedging a Space request forever.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The short timeout a startup probe gets.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

impl HttpDocker {
    /// Builds a client for one daemon endpoint.
    pub fn connect(host: &DockerHost) -> Result<Self, DockerError> {
        let builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(Policy::none());
        let (client, origin) = match host {
            DockerHost::Http(origin) => (
                builder.build().map_err(|error| {
                    DockerError::transport(format!("the Docker client cannot be built: {error}"))
                })?,
                origin.clone(),
            ),
            DockerHost::Unix(path) => {
                #[cfg(unix)]
                {
                    (
                        builder
                            .unix_socket(path.as_path())
                            .build()
                            .map_err(|error| {
                                DockerError::transport(format!(
                                    "the Docker client cannot use {}: {error}",
                                    path.display()
                                ))
                            })?,
                        "http://localhost".to_owned(),
                    )
                }
                #[cfg(not(unix))]
                {
                    return Err(DockerError::transport(format!(
                        "the Docker endpoint {} is a Unix socket, which this platform cannot open; set DOCKER_HOST to an http:// endpoint",
                        path.display()
                    )));
                }
            }
        };
        Ok(Self {
            client,
            origin,
            api_version: API_VERSION.to_owned(),
        })
    }

    /// Reads the daemon's `/version` through the unversioned path.
    pub async fn daemon_version(&self) -> Result<DaemonVersion, DockerError> {
        let request = DockerRequest::get("/version");
        let value = self.send(&request, false, Some(PROBE_TIMEOUT)).await?;
        DaemonVersion::parse(&value)
    }

    async fn send(
        &self,
        request: &DockerRequest,
        versioned: bool,
        timeout: Option<Duration>,
    ) -> Result<Value, DockerError> {
        let path = if versioned {
            format!("/{}{}", self.api_version, request.path)
        } else {
            request.path.clone()
        };
        let url = format!("{}{}", self.origin, path);
        let method = reqwest::Method::from_bytes(request.method.as_str().as_bytes())
            .map_err(|error| DockerError::transport(format!("unknown Docker method: {error}")))?;
        let mut builder = self.client.request(method, &url);
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(|error| {
            DockerError::transport(format!(
                "Docker {} {} could not be reached at {}: {error}",
                request.method.as_str(),
                request.path,
                self.origin
            ))
        })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            DockerError::transport(format!(
                "Docker {} {} answered with an unreadable body: {error}",
                request.method.as_str(),
                request.path
            ))
        })?;
        // Docker answers 304 when a start or stop finds the container already
        // in the requested state; the Supervisor treats that as success.
        if !status.is_success() && status != reqwest::StatusCode::NOT_MODIFIED {
            return Err(DockerError::http(request, status.as_u16(), &text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|error| {
            DockerError::transport(format!(
                "Docker {} {} answered with invalid JSON: {error}",
                request.method.as_str(),
                request.path
            ))
        })
    }

    /// Checks one endpoint and returns its version.
    pub async fn probe(&self) -> Result<DaemonVersion, DockerError> {
        self.daemon_version().await
    }

    /// The origin, for a startup log line.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The versioned prefix, for a startup log line.
    #[must_use]
    pub fn api_version(&self) -> &str {
        &self.api_version
    }
}

impl Docker for HttpDocker {
    fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
        Box::pin(async move { self.send(&request, true, None).await })
    }
}

/// The daemon the Supervisor starts against.
pub struct ConnectedDocker {
    /// The client every lifecycle request uses.
    pub client: HttpDocker,
    /// The version the startup probe read.
    pub version: DaemonVersion,
}

/// Finds and checks a Docker daemon.
///
/// Every endpoint is tried in order. A daemon older than [`MINIMUM_API_VERSION`]
/// is not skipped: the endpoint that answered is the one the machine would use,
/// and starting against an older engine risks mounting the wrong volume.
pub async fn connect(
    env: Option<&str>,
    home: Option<&Path>,
) -> Result<ConnectedDocker, DockerError> {
    let hosts = DockerHost::candidates(env, home)?;
    if hosts.is_empty() {
        return Err(DockerError::transport(
            "no Docker endpoint is configured; set DOCKER_HOST to a unix:// or http:// endpoint",
        ));
    }
    let mut attempts = Vec::with_capacity(hosts.len());
    for host in hosts {
        let client = match HttpDocker::connect(&host) {
            Ok(client) => client,
            Err(error) => {
                attempts.push(format!("{}: {error}", host.describe()));
                continue;
            }
        };
        match client.daemon_version().await {
            Ok(version) => {
                return Ok(ConnectedDocker { client, version });
            }
            Err(error) => attempts.push(format!("{}: {error}", host.describe())),
        }
    }
    Err(DockerError::transport(format!(
        "the Docker API could not be reached. Start Docker Desktop, OrbStack, Colima, or Rancher Desktop, or set DOCKER_HOST to a unix:// or http:// endpoint. Tried {}",
        attempts.join("; ")
    )))
}

/// Parses `host:port` for a local upstream, rejecting an off-machine host.
pub fn loopback_address(authority: &str) -> Result<SocketAddr, String> {
    let (host, port) = split_authority(authority)?;
    let port = port.ok_or_else(|| "the Space address has no port".to_owned())?;
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return Ok(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    let address = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&host);
    let Ok(address) = address.parse::<std::net::IpAddr>() else {
        return Err("the Space address is not a loopback host".to_owned());
    };
    if !address.is_loopback() {
        return Err("the Space address is not a loopback host".to_owned());
    }
    Ok(SocketAddr::new(address, port))
}

/// Splits an authority into a lowercased host and its port.
pub fn split_authority(value: &str) -> Result<(String, Option<u16>), String> {
    if value.is_empty()
        || value.contains('/')
        || value.contains('?')
        || value.contains('#')
        || value.contains('@')
        || value.chars().any(char::is_whitespace)
    {
        return Err("the address is not a host and optional port".to_owned());
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return Err("the IPv6 address has no closing bracket".to_owned());
        };
        let port = match tail.strip_prefix(':') {
            Some(port) => Some(parse_port(port)?),
            None if tail.is_empty() => None,
            None => return Err("the address has text after the IPv6 address".to_owned()),
        };
        (format!("[{host}]"), port)
    } else {
        match value.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host.to_owned(), Some(parse_port(port)?)),
            Some(_) => return Err("an IPv6 address must use brackets".to_owned()),
            None => (value.to_owned(), None),
        }
    };
    if host.is_empty() {
        return Err("the address names no host".to_owned());
    }
    Ok((host.to_ascii_lowercase(), port))
}

fn parse_port(value: &str) -> Result<u16, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| "the port is not valid".to_owned())
}

/// Percent-encodes one Docker path segment.
///
/// Container names and image references contain `/` and `:`, which stay
/// literal only in the query string; a path segment encodes them.
#[must_use]
pub fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Percent-encodes a query value, keeping Docker's separators readable.
#[must_use]
pub fn encode_query(value: &str) -> String {
    encode_component(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_api_version_floor_is_one_forty_five() {
        assert!(api_version_at_least("1.45"));
        assert!(api_version_at_least("1.46"));
        assert!(api_version_at_least("2.0"));
        assert!(!api_version_at_least("1.44"));
        assert!(!api_version_at_least("0.99"));
        assert!(!api_version_at_least("1.45.0"));
        assert!(!api_version_at_least("v1.45"));
        assert!(!api_version_at_least("1."));
        assert!(!api_version_at_least(""));
        assert!(!api_version_at_least("1.x"));
    }

    #[test]
    fn an_old_daemon_is_refused_with_an_actionable_message() {
        let version = DaemonVersion {
            api_version: "1.43".to_owned(),
            version: Some("24.0".to_owned()),
        };
        let error = version.require_supported().unwrap_err();
        assert!(error.contains("1.43"), "{error}");
        assert!(error.contains("1.45"), "{error}");
        assert!(error.contains("upgrade"), "{error}");

        let current = DaemonVersion {
            api_version: "1.45".to_owned(),
            version: None,
        };
        assert!(current.require_supported().is_ok());
    }

    #[test]
    fn an_explicit_docker_host_is_authoritative() {
        let home = Path::new("/home/ada");
        let hosts = DockerHost::candidates(Some("unix:///run/custom.sock"), Some(home)).unwrap();
        assert_eq!(
            hosts,
            vec![DockerHost::Unix(PathBuf::from("/run/custom.sock"))]
        );
        assert!(DockerHost::candidates(Some("tcp://127.0.0.1:2375"), Some(home)).is_err());

        let default = DockerHost::candidates(None, Some(home)).unwrap();
        assert_eq!(
            default,
            vec![
                DockerHost::Unix(PathBuf::from("/var/run/docker.sock")),
                DockerHost::Unix(home.join(".orbstack/run/docker.sock")),
                DockerHost::Unix(home.join(".colima/default/docker.sock")),
                DockerHost::Unix(home.join(".rd/docker.sock")),
            ]
        );
    }

    #[test]
    fn docker_host_accepts_unix_and_http_endpoints_only() {
        assert_eq!(
            DockerHost::parse("unix:///var/run/docker.sock").unwrap(),
            DockerHost::Unix(PathBuf::from("/var/run/docker.sock"))
        );
        assert_eq!(
            DockerHost::parse("http://127.0.0.1:2375/").unwrap(),
            DockerHost::Http("http://127.0.0.1:2375".to_owned())
        );
        assert!(DockerHost::parse("tcp://127.0.0.1:2375").is_err());
        assert!(DockerHost::parse("unix://").is_err());
        assert!(DockerHost::parse("http://127.0.0.1:2375/prefix").is_err());
        assert!(DockerHost::parse("npipe:////./pipe/docker_engine").is_err());
    }

    #[test]
    fn path_segments_encode_the_docker_grammar() {
        assert_eq!(encode_component("neha-worker-abc"), "neha-worker-abc");
        assert_eq!(encode_component("neha/worker:dev"), "neha%2Fworker%3Adev");
        assert_eq!(encode_component("Ü"), "%C3%9C");
    }

    #[test]
    fn a_loopback_authority_keeps_its_port() {
        assert_eq!(
            loopback_address("localhost:7337").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 7337))
        );
        assert_eq!(
            loopback_address("neha-1234.localhost:7337").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 7337))
        );
        assert_eq!(
            loopback_address("127.0.0.1:7337").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 7337))
        );
        assert_eq!(
            loopback_address("[::1]:7337").unwrap(),
            "[::1]:7337".parse().unwrap()
        );
        assert!(loopback_address("localhost").is_err());
        assert!(loopback_address("example.com:7337").is_err());
        assert!(loopback_address("192.168.1.2:7337").is_err());
        assert!(loopback_address("user@localhost:7337").is_err());
    }

    #[tokio::test]
    async fn an_already_satisfied_lifecycle_answer_is_success() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::post;

        let app = Router::new().route(
            "/v1.45/containers/abc/stop",
            post(|| async { StatusCode::NOT_MODIFIED }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = HttpDocker::connect(&DockerHost::Http(format!("http://{address}"))).unwrap();
        let value = client
            .call(DockerRequest::post("/containers/abc/stop"))
            .await
            .unwrap();
        assert!(value.is_null());
        task.abort();
    }

    #[tokio::test]
    async fn connect_probes_version_through_the_unversioned_path() {
        use axum::Json;
        use axum::Router;
        use axum::routing::get;
        use serde_json::json;

        let app = Router::new().route(
            "/version",
            get(|| async { Json(json!({"ApiVersion": "1.55", "Version": "29.6.1"})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let endpoint = format!("http://{address}");
        let connected = connect(Some(&endpoint), None).await.unwrap();
        assert_eq!(connected.version.api_version, "1.55");
        assert_eq!(connected.version.version.as_deref(), Some("29.6.1"));
        task.abort();
    }
}
