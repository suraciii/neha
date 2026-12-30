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
    /// Upload an archive into a container filesystem.
    Put,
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
            Self::Put => "PUT",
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

/// One Docker image reference split into the parts the Engine API takes.
///
/// Docker accepts three shapes: a repository (`alpine`), a repository and tag
/// (`alpine:3.20`), and a repository pinned to a digest
/// (`alpine@sha256:...`). The pull endpoint needs the repository as
/// `fromImage` and, for a tag, a separate `tag` value; a digest is part of
/// `fromImage` and has no tag.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageReference {
    /// The repository, without a tag or digest.
    repository: String,
    /// The tag, when the reference names one.
    tag: Option<String>,
    /// The digest, when the reference names one.
    digest: Option<String>,
}

impl ImageReference {
    /// Parses an image reference the Engine API can inspect and pull.
    pub fn parse(value: &str) -> Result<Self, DockerError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(DockerError::transport("the image reference is empty"));
        }
        if value
            .chars()
            .any(|character| character.is_ascii_whitespace() || character.is_control())
        {
            return Err(DockerError::transport(format!(
                "the image reference {value:?} contains whitespace or control characters"
            )));
        }
        if value.contains("://") {
            return Err(DockerError::transport(format!(
                "the image reference {value:?} is a URL, not a Docker image name"
            )));
        }
        let (name, digest) = match value.split_once('@') {
            Some((name, digest)) => {
                let Some((algorithm, encoded)) = digest.split_once(':') else {
                    return Err(DockerError::transport(format!(
                        "the image digest in {value:?} has no algorithm"
                    )));
                };
                if algorithm.is_empty()
                    || encoded.is_empty()
                    || encoded.contains('@')
                    || !algorithm.chars().all(|character| {
                        character.is_ascii_alphanumeric()
                            || matches!(character, '+' | '.' | '_' | '-')
                    })
                    || !encoded
                        .chars()
                        .all(|character| character.is_ascii_hexdigit())
                {
                    return Err(DockerError::transport(format!(
                        "the image digest in {value:?} is not a digest"
                    )));
                }
                (name, Some(digest.to_owned()))
            }
            None => (value, None),
        };
        if name.is_empty() {
            return Err(DockerError::transport(format!(
                "the image reference {value:?} names no repository"
            )));
        }
        // A colon only starts a tag when it is after the last slash; otherwise
        // it belongs to a registry host's port.
        let (repository, tag) = match name.rfind(':') {
            Some(index) if !name[index + 1..].contains('/') => {
                let tag = &name[index + 1..];
                if tag.is_empty() {
                    return Err(DockerError::transport(format!(
                        "the image reference {value:?} has an empty tag"
                    )));
                }
                (&name[..index], Some(tag.to_owned()))
            }
            _ => (name, None),
        };
        if repository.is_empty() {
            return Err(DockerError::transport(format!(
                "the image reference {value:?} names no repository"
            )));
        }
        Ok(Self {
            repository: repository.to_owned(),
            tag,
            digest,
        })
    }

    /// The reference Docker inspects: the tag or digest when named, otherwise
    /// `latest`, which is the tag a create without one resolves.
    #[must_use]
    pub fn inspect_name(&self) -> String {
        match (&self.digest, &self.tag) {
            (Some(digest), _) => format!("{}@{digest}", self.repository),
            (None, Some(tag)) => format!("{}:{tag}", self.repository),
            (None, None) => format!("{}:latest", self.repository),
        }
    }

    /// The `GET /images/{name}/json` request for this reference.
    #[must_use]
    pub fn inspect_request(&self) -> DockerRequest {
        DockerRequest::get(format!(
            "/images/{}/json",
            encode_component(&self.inspect_name())
        ))
    }

    /// The `POST /images/create` request that pulls this reference.
    ///
    /// A digest reference is pulled as `fromImage=repo@sha256:...`, without a
    /// `tag` parameter; a tag (or its default `latest`) is a separate value.
    #[must_use]
    pub fn pull_request(&self) -> DockerRequest {
        let path = match &self.digest {
            Some(digest) => format!(
                "/images/create?fromImage={}",
                encode_query(&format!("{}@{digest}", self.repository))
            ),
            None => format!(
                "/images/create?fromImage={}&tag={}",
                encode_query(&self.repository),
                encode_query(self.tag.as_deref().unwrap_or("latest"))
            ),
        };
        DockerRequest::post(path)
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

    /// Builds the failure for a progress message that reports an error.
    #[must_use]
    pub fn stream(request: &DockerRequest, detail: &str) -> Self {
        let detail = detail.trim();
        let message = if detail.is_empty() {
            format!("Docker {} {} failed", request.method.as_str(), request.path)
        } else {
            format!(
                "Docker {} {} failed: {detail}",
                request.method.as_str(),
                request.path
            )
        };
        Self {
            message,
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

    /// Sends one request whose answer is a stream of JSON progress messages,
    /// consuming it to the end.
    ///
    /// Docker's image pull answers `200` and then one JSON object per line,
    /// including an `error` object on a failed pull. Consuming the stream is
    /// what completes the pull; the last message is the only completion signal.
    fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>>;

    /// Uploads one tar archive into a container filesystem before it starts.
    ///
    /// Docker refuses this for a container created with a read-only root, so
    /// the transfer path uses a never-started staging container and a
    /// credential volume.
    fn put_archive<'a>(
        &'a self,
        container: &'a str,
        path: &'a str,
        tar: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), DockerError>> {
        let _ = (container, path, tar);
        Box::pin(async {
            Err(DockerError::transport(
                "this Docker client does not support put_archive",
            ))
        })
    }

    /// Reads the stdout of one finished container, with Docker's log frame
    /// headers removed.
    fn logs<'a>(&'a self, container: &'a str) -> BoxFuture<'a, Result<Vec<u8>, DockerError>> {
        let _ = container;
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Verifies that the Docker daemon is reachable and accepts the client's
    /// negotiated API version (`GET /v<api>/_ping`).
    fn ping<'a>(&'a self) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Inspects one image reference and returns its immutable local id.
///
/// `Ok(None)` is the engine's own "no such image"; every other failure is the
/// engine being unreadable, not proof of absence.
pub async fn inspect_image(
    docker: &dyn Docker,
    reference: &ImageReference,
) -> Result<Option<String>, DockerError> {
    let inspected = match docker.call(reference.inspect_request()).await {
        Ok(inspected) => inspected,
        Err(error) if error.is_not_found() => return Ok(None),
        Err(error) => return Err(error),
    };
    inspected
        .get("Id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .map(Some)
        .ok_or_else(|| {
            DockerError::transport(format!(
                "Docker returned no image id for {:?}",
                reference.inspect_name()
            ))
        })
}

/// Pulls one image reference and consumes its progress stream.
pub async fn pull_image(
    docker: &dyn Docker,
    reference: &ImageReference,
) -> Result<(), DockerError> {
    docker.stream(reference.pull_request()).await
}

/// Waits for one container to finish and returns its exit status.
pub async fn wait_container(docker: &dyn Docker, id: &str) -> Result<i64, DockerError> {
    let value = docker
        .call(DockerRequest::post(format!(
            "/containers/{}/wait",
            encode_component(id)
        )))
        .await?;
    value
        .get("StatusCode")
        .and_then(Value::as_i64)
        .ok_or_else(|| DockerError::transport("Docker returned no container exit status"))
}

/// Removes one container, treating a container that is already gone as done.
pub async fn remove_container(docker: &dyn Docker, id: &str) -> Result<(), DockerError> {
    match docker
        .call(DockerRequest::delete(format!(
            "/containers/{}?force=1",
            encode_component(id)
        )))
        .await
    {
        Ok(_) => Ok(()),
        Err(error) if error.is_not_found() => Ok(()),
        Err(error) => Err(error),
    }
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
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DaemonVersion {
    /// The daemon's highest API version, such as `1.45` or `1.52`.
    pub api_version: String,
    /// The oldest API version the daemon accepts, such as `1.24` or `1.44`.
    pub min_api_version: Option<String>,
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
            min_api_version: value
                .get("MinAPIVersion")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            version: value
                .get("Version")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Refuses a daemon older than the contract requires for named-volume modes.
    pub fn require_supported(&self) -> Result<(), String> {
        self.require_at_least(MINIMUM_API_VERSION)
    }

    /// Refuses a daemon older than `minimum`.
    pub fn require_at_least(&self, minimum: (u32, u32)) -> Result<(), String> {
        if api_version_at_least_version(&self.api_version, minimum) {
            return Ok(());
        }
        if minimum == MINIMUM_API_VERSION {
            Err(format!(
                "Docker API {} is older than {}.{}. The Supervisor requires Docker API {}.{} or newer for named-volume mounts and refuses to start against an older engine; upgrade Docker Desktop, OrbStack, Colima, or Docker Engine (26.0 or newer) and try again.",
                self.api_version, minimum.0, minimum.1, minimum.0, minimum.1
            ))
        } else {
            Err(format!(
                "Docker API {} is older than {}.{}. Upgrade Docker Engine and try again.",
                self.api_version, minimum.0, minimum.1
            ))
        }
    }

    /// Selects a Docker API version prefix (`v<major>.<minor>`) accepted by
    /// both this storage mode and the daemon.
    ///
    /// Keeps `negotiated` within
    /// `[max(minimum, daemon.MinAPIVersion), daemon.ApiVersion]`, preferring
    /// `preferred` whenever the daemon supports it. Older Docker 24/25
    /// host-bind engines negotiate `v1.43`/`v1.44`, while Docker 26–29+
    /// negotiate `v1.45` (or higher if a future engine raises `MinAPIVersion`).
    pub fn negotiate_api_version(
        &self,
        minimum: (u32, u32),
        preferred: (u32, u32),
    ) -> Result<String, String> {
        self.require_at_least(minimum)?;
        let daemon_max = parse_api_version(&self.api_version).ok_or_else(|| {
            format!(
                "Docker returned an invalid ApiVersion: {}",
                self.api_version
            )
        })?;
        let daemon_min = match self.min_api_version.as_deref() {
            Some(raw) => {
                let parsed = parse_api_version(raw)
                    .ok_or_else(|| format!("Docker returned an invalid MinAPIVersion: {raw}"))?;
                if parsed > daemon_max {
                    return Err(format!(
                        "Docker reported MinAPIVersion {raw} newer than ApiVersion {}",
                        self.api_version
                    ));
                }
                parsed
            }
            None => (0, 0),
        };
        let baseline = preferred.min(daemon_max).max(minimum);
        let negotiated = baseline.max(daemon_min);
        Ok(format!("v{}.{}", negotiated.0, negotiated.1))
    }
}

/// Parses a `major.minor` Docker API version string.
#[must_use]
pub fn parse_api_version(value: &str) -> Option<(u32, u32)> {
    let value = value.trim();
    let mut parts = value.split('.');
    let (Some(major), Some(minor), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if !major.bytes().all(|byte| byte.is_ascii_digit())
        || !minor.bytes().all(|byte| byte.is_ascii_digit())
        || major.is_empty()
        || minor.is_empty()
    {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Whether a Docker `ApiVersion` reaches the minimum named-volume contract version.
///
/// The daemon reports `major.minor`; any other shape is unknown and refused.
#[must_use]
pub fn api_version_at_least(value: &str) -> bool {
    api_version_at_least_version(value, MINIMUM_API_VERSION)
}

/// Whether a Docker `ApiVersion` reaches `minimum`.
///
/// The daemon reports `major.minor`; any other shape is unknown and refused.
#[must_use]
pub fn api_version_at_least_version(value: &str, minimum: (u32, u32)) -> bool {
    parse_api_version(value).is_some_and(|version| version >= minimum)
}

/// The Docker client for one endpoint.
pub struct HttpDocker {
    client: reqwest::Client,
    stream_client: reqwest::Client,
    origin: String,
    api_version: String,
}

/// The timeout establishing a connection to the Docker daemon may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The timeout one control request may take.
///
/// A container start and a Workspace cleanup both finish well inside this; a
/// hung daemon fails the request instead of wedging a Space request forever.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The per-chunk idle timeout for long-running streaming calls such as image
/// pulls (`POST /images/create`). There is no total-request timeout so large
/// Worker images never abort mid-download while still progressing.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// The short timeout a startup probe gets.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// The largest unterminated progress message a pull may buffer.
const MAX_PROGRESS_BUFFER: usize = 4 * 1024 * 1024;

/// The largest credential archive a transfer can stage.
///
/// It covers the single URL, the headers object, and the multipart manifest,
/// each already bounded by the shared transfer contract, plus tar overhead.
const MAX_ARCHIVE_UPLOAD_BYTES: usize = neha::cluster::transfer::MAX_ARCHIVE_MANIFEST_BYTES
    + neha::cluster::transfer::MAX_TRANSFER_HEADERS_BYTES
    + neha::cluster::transfer::MAX_TRANSFER_URL_BYTES
    + 16 * 1024;

/// The most engine stdout one finished transfer may produce.
///
/// The Worker only prints its result JSON and ordinary diagnostics; the bound
/// keeps a runaway container from making the Supervisor buffer unbounded data.
const MAX_TRANSFER_LOGS_BYTES: usize = 256 * 1024;

impl HttpDocker {
    /// Builds a client for one daemon endpoint using the default API version.
    pub fn connect(host: &DockerHost) -> Result<Self, DockerError> {
        Self::connect_with_version(host, API_VERSION)
    }

    /// Builds a client for one daemon endpoint using an explicit API version
    /// prefix such as `v1.43` or `v1.45`.
    pub fn connect_with_version(
        host: &DockerHost,
        api_version: impl Into<String>,
    ) -> Result<Self, DockerError> {
        Self::connect_with_timeouts(host, api_version, REQUEST_TIMEOUT, STREAM_IDLE_TIMEOUT)
    }

    fn connect_with_timeouts(
        host: &DockerHost,
        api_version: impl Into<String>,
        request_timeout: Duration,
        stream_idle_timeout: Duration,
    ) -> Result<Self, DockerError> {
        let (client, origin) = build_http_client(host, Some(request_timeout), None)?;
        let (stream_client, _) = build_http_client(host, None, Some(stream_idle_timeout))?;
        Ok(Self {
            client,
            stream_client,
            origin,
            api_version: api_version.into(),
        })
    }

    /// Returns a copy of this client using `api_version` (such as `v1.45`) for
    /// all versioned Docker API calls.
    #[must_use]
    pub fn with_api_version(mut self, api_version: impl Into<String>) -> Self {
        self.api_version = api_version.into();
        self
    }

    /// Reads the daemon's `/version` through the unversioned path.
    pub async fn daemon_version(&self) -> Result<DaemonVersion, DockerError> {
        let request = DockerRequest::get("/version");
        let value = self.send(&request, false, Some(PROBE_TIMEOUT)).await?;
        DaemonVersion::parse(&value)
    }

    /// Verifies that the daemon accepts the negotiated API version via
    /// `GET /v<api>/_ping`. Docker answers plain text (`OK`), not JSON.
    pub async fn ping_daemon(&self) -> Result<(), DockerError> {
        let request = DockerRequest::get("/_ping");
        let response = self
            .builder(&request, true)?
            .timeout(PROBE_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                DockerError::transport(format!(
                    "Docker GET /_ping could not be reached at {}: {error}",
                    self.origin
                ))
            })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(DockerError::http(&request, status.as_u16(), &text));
        }
        Ok(())
    }

    async fn send(
        &self,
        request: &DockerRequest,
        versioned: bool,
        timeout: Option<Duration>,
    ) -> Result<Value, DockerError> {
        let mut builder = self.builder(request, versioned)?;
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

    /// Builds the HTTP request for one Engine API call.
    fn builder(
        &self,
        request: &DockerRequest,
        versioned: bool,
    ) -> Result<reqwest::RequestBuilder, DockerError> {
        self.builder_with(&self.client, request, versioned)
    }

    fn builder_with(
        &self,
        client: &reqwest::Client,
        request: &DockerRequest,
        versioned: bool,
    ) -> Result<reqwest::RequestBuilder, DockerError> {
        let path = if versioned {
            format!("/{}{}", self.api_version, request.path)
        } else {
            request.path.clone()
        };
        let url = format!("{}{}", self.origin, path);
        let method = reqwest::Method::from_bytes(request.method.as_str().as_bytes())
            .map_err(|error| DockerError::transport(format!("unknown Docker method: {error}")))?;
        Ok(client.request(method, url))
    }

    /// Reads a JSON progress stream to its end.
    async fn stream_json(
        &self,
        request: &DockerRequest,
        response: reqwest::Response,
    ) -> Result<(), DockerError> {
        use futures_util::StreamExt as _;

        let mut body = response.bytes_stream();
        let mut buffer = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|error| {
                DockerError::transport(format!(
                    "Docker {} {} progress stream broke: {error}",
                    request.method.as_str(),
                    request.path
                ))
            })?;
            buffer.extend_from_slice(&chunk);
            let mut consumed = 0;
            loop {
                let mut values =
                    serde_json::Deserializer::from_slice(&buffer[consumed..]).into_iter::<Value>();
                let Some(value) = values.next() else {
                    break;
                };
                let value = match value {
                    Ok(value) => value,
                    // A message may be split across chunks; wait for more.
                    Err(error) if error.is_eof() => break,
                    Err(error) => {
                        return Err(DockerError::stream(
                            request,
                            &format!("the progress stream is not JSON: {error}"),
                        ));
                    }
                };
                consumed += values.byte_offset();
                let failure = value
                    .pointer("/errorDetail/message")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("error").and_then(Value::as_str));
                if let Some(failure) = failure {
                    return Err(DockerError::stream(request, failure));
                }
            }
            if consumed > 0 {
                buffer.drain(..consumed);
            }
            if buffer.len() > MAX_PROGRESS_BUFFER {
                return Err(DockerError::stream(
                    request,
                    "the progress stream carries an oversized message",
                ));
            }
        }
        if !buffer.iter().all(u8::is_ascii_whitespace) {
            return Err(DockerError::stream(
                request,
                "the progress stream ended with an incomplete message",
            ));
        }
        Ok(())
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

    fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async move {
            let response = self
                .builder_with(&self.stream_client, &request, true)?
                .send()
                .await
                .map_err(|error| {
                    DockerError::transport(format!(
                        "Docker {} {} could not be reached at {}: {error}",
                        request.method.as_str(),
                        request.path,
                        self.origin
                    ))
                })?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(DockerError::http(&request, status.as_u16(), &text));
            }
            self.stream_json(&request, response).await
        })
    }

    fn put_archive<'a>(
        &'a self,
        container: &'a str,
        path: &'a str,
        tar: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async move {
            if tar.len() > MAX_ARCHIVE_UPLOAD_BYTES {
                return Err(DockerError::transport(
                    "the transfer credential archive is too large",
                ));
            }
            let request = DockerRequest::new(
                DockerMethod::Put,
                format!(
                    "/containers/{}/archive?path={}",
                    encode_component(container),
                    encode_query(path)
                ),
            );
            let response = self
                .builder(&request, true)?
                .header(reqwest::header::CONTENT_TYPE, "application/x-tar")
                .timeout(REQUEST_TIMEOUT)
                .body(tar)
                .send()
                .await
                .map_err(|error| {
                    DockerError::transport(format!(
                        "Docker {} {} could not be reached at {}: {error}",
                        request.method.as_str(),
                        request.path,
                        self.origin
                    ))
                })?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(DockerError::http(&request, status.as_u16(), &text));
            }
            Ok(())
        })
    }

    fn logs<'a>(&'a self, container: &'a str) -> BoxFuture<'a, Result<Vec<u8>, DockerError>> {
        Box::pin(async move {
            use futures_util::StreamExt as _;

            let request = DockerRequest::get(format!(
                "/containers/{}/logs?stdout=1&stderr=0",
                encode_component(container)
            ));
            let response = self
                .builder(&request, true)?
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|error| {
                    DockerError::transport(format!(
                        "Docker {} {} could not be reached at {}: {error}",
                        request.method.as_str(),
                        request.path,
                        self.origin
                    ))
                })?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(DockerError::http(&request, status.as_u16(), &text));
            }
            let mut raw = Vec::new();
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|error| {
                    DockerError::transport(format!(
                        "Docker {} {} log stream broke: {error}",
                        request.method.as_str(),
                        request.path
                    ))
                })?;
                if raw.len().saturating_add(chunk.len()) > MAX_TRANSFER_LOGS_BYTES {
                    return Err(DockerError::transport(
                        "the transfer container logs are too large",
                    ));
                }
                raw.extend_from_slice(&chunk);
            }
            demux_logs(&request, &raw)
        })
    }

    fn ping<'a>(&'a self) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async move { self.ping_daemon().await })
    }
}

/// Removes Docker's eight-byte log frame headers and returns stdout only.
///
/// Non-TTY containers answer with `[stream, 0, 0, 0, length]` frames. Stderr is
/// discarded: transfer failures are reported by state, never by echoing logs.
fn demux_logs(request: &DockerRequest, raw: &[u8]) -> Result<Vec<u8>, DockerError> {
    let mut stdout = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        if rest.len() < 8 {
            return Err(DockerError::transport(format!(
                "Docker {} {} answered a short log frame",
                request.method.as_str(),
                request.path
            )));
        }
        let stream = rest[0];
        let length = u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
        let Some(end) = 8usize.checked_add(length) else {
            return Err(DockerError::transport("the log frame length overflows"));
        };
        if rest.len() < end {
            return Err(DockerError::transport(format!(
                "Docker {} {} ended inside a log frame",
                request.method.as_str(),
                request.path
            )));
        }
        if stream == 1 {
            stdout.extend_from_slice(&rest[8..end]);
        }
        rest = &rest[end..];
    }
    Ok(stdout)
}

fn build_http_client(
    host: &DockerHost,
    total_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
) -> Result<(reqwest::Client, String), DockerError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(Policy::none());
    if let Some(timeout) = total_timeout {
        builder = builder.timeout(timeout);
    }
    if let Some(timeout) = read_timeout {
        builder = builder.read_timeout(timeout);
    }
    match host {
        DockerHost::Http(origin) => {
            if is_loopback_origin(origin) {
                builder = builder.no_proxy();
            }
            Ok((
                builder.build().map_err(|error| {
                    DockerError::transport(format!("the Docker client cannot be built: {error}"))
                })?,
                origin.clone(),
            ))
        }
        DockerHost::Unix(path) => {
            #[cfg(unix)]
            {
                // A Unix-socket transport connects locally via `http://localhost`
                // and must never be hijacked by an environment `HTTP_PROXY`.
                Ok((
                    builder
                        .no_proxy()
                        .unix_socket(path.as_path())
                        .build()
                        .map_err(|error| {
                            DockerError::transport(format!(
                                "the Docker client cannot use {}: {error}",
                                path.display()
                            ))
                        })?,
                    "http://localhost".to_owned(),
                ))
            }
            #[cfg(not(unix))]
            {
                Err(DockerError::transport(format!(
                    "the Docker endpoint {} is a Unix socket, which this platform cannot open; set DOCKER_HOST to an http:// endpoint",
                    path.display()
                )))
            }
        }
    }
}

fn is_loopback_origin(origin: &str) -> bool {
    let Some((_, rest)) = origin.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let Ok((host, _)) = split_authority(authority) else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    let bare = lower
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(&lower);
    bare.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// The daemon the Supervisor starts against.
pub struct ConnectedDocker {
    /// The client every lifecycle request uses.
    pub client: HttpDocker,
    /// The version the startup probe read.
    pub version: DaemonVersion,
}

/// Finds and checks a Docker daemon using the default API version.
///
/// Every endpoint is tried in order. A daemon older than [`MINIMUM_API_VERSION`]
/// is not skipped: the endpoint that answered is the one the machine would use,
/// and starting against an older engine risks mounting the wrong volume.
pub async fn connect(
    env: Option<&str>,
    home: Option<&Path>,
) -> Result<ConnectedDocker, DockerError> {
    connect_with_version(env, home, API_VERSION).await
}

/// Finds and checks a Docker daemon, configuring the returned client with
/// `api_version` (such as `v1.43` for bind mounts or `v1.45` for volumes).
pub async fn connect_with_version(
    env: Option<&str>,
    home: Option<&Path>,
    api_version: &str,
) -> Result<ConnectedDocker, DockerError> {
    let hosts = DockerHost::candidates(env, home)?;
    if hosts.is_empty() {
        return Err(DockerError::transport(
            "no Docker endpoint is configured; set DOCKER_HOST to a unix:// or http:// endpoint",
        ));
    }
    let mut attempts = Vec::with_capacity(hosts.len());
    for host in hosts {
        let client = match HttpDocker::connect_with_version(&host, api_version) {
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
            min_api_version: Some("1.24".to_owned()),
            version: Some("24.0".to_owned()),
        };
        let error = version.require_supported().unwrap_err();
        assert!(error.contains("1.43"), "{error}");
        assert!(error.contains("1.45"), "{error}");
        assert!(error.contains("upgrade"), "{error}");

        let current = DaemonVersion {
            api_version: "1.45".to_owned(),
            min_api_version: Some("1.24".to_owned()),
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
    fn image_references_split_repository_tags_digests_and_registry_ports() {
        let tagged = ImageReference::parse("ghcr.io/org/worker:2026.12.1").unwrap();
        assert_eq!(tagged.repository, "ghcr.io/org/worker");
        assert_eq!(tagged.tag.as_deref(), Some("2026.12.1"));
        assert!(tagged.digest.is_none());
        assert_eq!(tagged.inspect_name(), "ghcr.io/org/worker:2026.12.1");
        assert_eq!(
            tagged.pull_request().path,
            "/images/create?fromImage=ghcr.io%2Forg%2Fworker&tag=2026.12.1"
        );

        let port = ImageReference::parse("localhost:5000/worker").unwrap();
        assert_eq!(port.repository, "localhost:5000/worker");
        assert!(port.tag.is_none());
        assert_eq!(port.inspect_name(), "localhost:5000/worker:latest");
        assert_eq!(
            port.pull_request().path,
            "/images/create?fromImage=localhost%3A5000%2Fworker&tag=latest"
        );

        let digest = format!("sha256:{}", "a".repeat(64));
        let pinned = ImageReference::parse(&format!("alpine@{digest}")).unwrap();
        assert_eq!(pinned.repository, "alpine");
        assert!(pinned.tag.is_none());
        assert_eq!(pinned.inspect_name(), format!("alpine@{digest}"));
        let pull = pinned.pull_request().path;
        assert_eq!(
            pull,
            format!(
                "/images/create?fromImage={}",
                encode_query(&format!("alpine@{digest}"))
            )
        );
        assert!(!pull.contains("tag="));

        for invalid in [
            "",
            "a b",
            "repo@digest",
            "repo@sha256:not-hex",
            "repo:",
            "https://registry.example/worker:1",
        ] {
            assert!(
                ImageReference::parse(invalid).is_err(),
                "{invalid} must be refused"
            );
        }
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

    /// Serves one pull progress body and returns its client.
    async fn pull_server(body: &'static str) -> (HttpDocker, tokio::task::JoinHandle<()>) {
        use axum::Router;
        use axum::routing::post;

        let app = Router::new().route("/v1.45/images/create", post(move || async move { body }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = HttpDocker::connect(&DockerHost::Http(format!("http://{address}"))).unwrap();
        (client, task)
    }

    #[tokio::test]
    async fn a_pull_progress_stream_is_read_to_the_end() {
        let (client, task) = pull_server(
            "{\"status\":\"Pulling from library/alpine\",\"id\":\"3.20\"}\r\n{\"status\":\"Download complete\"}\r\n",
        )
        .await;
        client
            .stream(DockerRequest::post(
                "/images/create?fromImage=alpine&tag=3.20",
            ))
            .await
            .unwrap();
        task.abort();
    }

    #[tokio::test]
    async fn transfer_logs_request_only_stdout_and_unframe_the_payload() {
        use std::sync::{Arc, Mutex};

        use axum::Router;
        use axum::extract::RawQuery;
        use axum::routing::get;

        let seen = Arc::new(Mutex::new(None::<String>));
        let handler_seen = Arc::clone(&seen);
        let app = Router::new().route(
            "/v1.45/containers/abc/logs",
            get(move |RawQuery(query): RawQuery| {
                let seen = Arc::clone(&handler_seen);
                async move {
                    *seen.lock().unwrap() = query;
                    let mut body = vec![2, 0, 0, 0, 0, 0, 0, 5];
                    body.extend_from_slice(b"error");
                    body.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 5]);
                    body.extend_from_slice(b"hello");
                    body
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = HttpDocker::connect(&DockerHost::Http(format!("http://{address}"))).unwrap();
        assert_eq!(client.logs("abc").await.unwrap(), b"hello");
        assert_eq!(
            seen.lock().unwrap().as_deref(),
            Some("stdout=1&stderr=0"),
            "the transfer result is stdout only"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_pull_progress_error_is_a_readable_failure() {
        let (client, task) = pull_server(
            "{\"status\":\"Pulling\"}\n{\"errorDetail\":{\"message\":\"manifest unknown\"},\"error\":\"manifest unknown\"}\n",
        )
        .await;
        let error = client
            .stream(DockerRequest::post(
                "/images/create?fromImage=alpine&tag=missing",
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("manifest unknown"), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn a_refused_pull_is_a_readable_failure() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::post;

        let app = Router::new().route(
            "/v1.45/images/create",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "registry broke") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = HttpDocker::connect(&DockerHost::Http(format!("http://{address}"))).unwrap();
        let error = client
            .stream(DockerRequest::post(
                "/images/create?fromImage=alpine&tag=3.20",
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("HTTP 500"), "{error}");
        assert!(error.to_string().contains("registry broke"), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn each_mount_mode_selects_its_docker_api_version() {
        use axum::Json;
        use axum::Router;
        use axum::routing::get;
        use serde_json::json;

        let app = Router::new()
            .route(
                "/v1.43/ping",
                get(|| async { Json(json!({"api": "v1.43"})) }),
            )
            .route(
                "/v1.45/ping",
                get(|| async { Json(json!({"api": "v1.45"})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let host = DockerHost::Http(format!("http://{address}"));

        let bind_client = HttpDocker::connect_with_version(&host, "v1.43").unwrap();
        assert_eq!(
            bind_client.call(DockerRequest::get("/ping")).await.unwrap()["api"],
            "v1.43"
        );
        let volume_client = HttpDocker::connect_with_version(&host, "v1.45").unwrap();
        assert_eq!(
            volume_client
                .call(DockerRequest::get("/ping"))
                .await
                .unwrap()["api"],
            "v1.45"
        );
        task.abort();
    }

    #[test]
    fn bind_mode_accepts_api_1_43_and_refuses_older() {
        let v143 = DaemonVersion {
            api_version: "1.43".to_owned(),
            min_api_version: Some("1.24".to_owned()),
            version: Some("24.0".to_owned()),
        };
        assert!(v143.require_at_least((1, 43)).is_ok());
        assert!(v143.require_at_least((1, 45)).is_err());

        let v142 = DaemonVersion {
            api_version: "1.42".to_owned(),
            min_api_version: Some("1.24".to_owned()),
            version: Some("23.0".to_owned()),
        };
        assert!(v142.require_at_least((1, 43)).is_err());
    }

    #[test]
    fn api_version_negotiation_respects_mode_floor_and_daemon_min_api() {
        // Docker 24 (1.43 / min 1.24) + HostBind stays on v1.43.
        let docker_24 = DaemonVersion {
            api_version: "1.43".to_owned(),
            min_api_version: Some("1.24".to_owned()),
            version: Some("24.0.9".to_owned()),
        };
        assert_eq!(
            docker_24.negotiate_api_version((1, 43), (1, 45)).unwrap(),
            "v1.43"
        );
        assert!(docker_24.negotiate_api_version((1, 45), (1, 45)).is_err());

        // Docker 29 (1.52 / min 1.44) + HostBind negotiates v1.45 instead of v1.43.
        let docker_29 = DaemonVersion {
            api_version: "1.52".to_owned(),
            min_api_version: Some("1.44".to_owned()),
            version: Some("29.1.3".to_owned()),
        };
        assert_eq!(
            docker_29.negotiate_api_version((1, 43), (1, 45)).unwrap(),
            "v1.45"
        );

        // Future Docker engine raising MinAPIVersion above 1.45 negotiates upward.
        let future_docker = DaemonVersion {
            api_version: "1.56".to_owned(),
            min_api_version: Some("1.47".to_owned()),
            version: Some("32.0.0".to_owned()),
        };
        assert_eq!(
            future_docker
                .negotiate_api_version((1, 43), (1, 45))
                .unwrap(),
            "v1.47"
        );
        assert_eq!(
            future_docker
                .negotiate_api_version((1, 45), (1, 45))
                .unwrap(),
            "v1.47"
        );

        // Inconsistent daemon reporting MinAPIVersion > ApiVersion is refused.
        let broken = DaemonVersion {
            api_version: "1.45".to_owned(),
            min_api_version: Some("1.46".to_owned()),
            version: None,
        };
        assert!(broken.negotiate_api_version((1, 43), (1, 45)).is_err());
    }

    #[tokio::test]
    async fn ping_daemon_accepts_plain_text_ok_and_surfaces_version_rejection() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::get;

        let app = Router::new()
            .route("/v1.45/_ping", get(|| async { "OK" }))
            .route(
                "/v1.43/_ping",
                get(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        r#"{"message":"client version 1.43 is too old. Minimum supported API version is 1.44"}"#,
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let host = DockerHost::Http(format!("http://{addr}"));

        let ok_client = HttpDocker::connect_with_version(&host, "v1.45").unwrap();
        assert!(ok_client.ping_daemon().await.is_ok());

        let old_client = HttpDocker::connect_with_version(&host, "v1.43").unwrap();
        let err = old_client.ping_daemon().await.unwrap_err().to_string();
        assert!(err.contains("1.44"), "{err}");
        task.abort();
    }

    #[tokio::test]
    async fn image_pull_stream_is_not_aborted_by_the_control_request_timeout() {
        use axum::Router;
        use axum::body::Body;
        use axum::routing::post;
        use futures_util::stream;

        let app = Router::new().route(
            "/v1.45/images/create",
            post(|| async {
                // Emit 5 chunks 40ms apart (~200ms total): well past the 80ms
                // control request timeout, well within the 500ms stream idle
                // timeout.
                let chunks = stream::unfold(0_u8, |step| async move {
                    if step >= 5 {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    let line = format!("{{\"status\":\"layer {step}\"}}\n");
                    Some((Ok::<_, std::io::Error>(line), step + 1))
                });
                Body::from_stream(chunks)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let host = DockerHost::Http(format!("http://{address}"));
        let client = HttpDocker::connect_with_timeouts(
            &host,
            API_VERSION,
            Duration::from_millis(80),
            Duration::from_millis(500),
        )
        .unwrap();

        // A normal control call against the same slow stream times out at 80ms.
        assert!(
            client
                .call(DockerRequest::post("/images/create?fromImage=slow"))
                .await
                .is_err()
        );
        // The streaming pull client has no total-request timeout and succeeds.
        client
            .stream(DockerRequest::post("/images/create?fromImage=slow"))
            .await
            .unwrap();
        task.abort();
    }
}
