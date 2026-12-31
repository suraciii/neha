//! The three distribution sources and the upstream HTTP guard.
//!
//! An operator releases directory is read from disk and verified with the
//! operator's key. The official upstream is reached only through HTTPS by a
//! client that carries no credential and re-validates every redirect hop
//! against the deployment's outbound policy, so a configured mirror can
//! never turn the Space into a proxy for its private network. The Space's
//! own executable is packed once per build when the operator allows it.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bytes::Bytes;
use ed25519_dalek::VerifyingKey;
use flate2::{Compression, GzBuilder};
use futures_util::{Stream, StreamExt};
use neha::build_info;
use neha::computer::{CHANNEL_VERSION, MIN_CHANNEL_VERSION};
use neha_crypto::release_manifest::{
    ManifestError, ReleaseArtifact, ReleaseManifest, UpdateManifestResponse, UpdateSourceKind,
    official_verifying_key, parse_manifest, verify_manifest, verifying_key_from_text,
};
use neha_net::net::{SecurityPolicy, apply_outbound_policy, endpoint_is_allowed, url_is_loopback};
use reqwest::Url;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::Mutex;

use super::cache::{ArtifactCache, CacheKey, Expected};
use super::{ARTIFACT_PATH_PREFIX, CLI_ARTIFACT_KIND, UpdateError};

/// The operator directory holding `manifest.json`, its signature, and the
/// release archives.
pub const RELEASES_DIR_ENV: &str = "NEHA_COMPUTER_RELEASES_DIR";
/// The Ed25519 public key (base64url or hex) that signs operator manifests.
pub const UPDATE_PUBKEY_ENV: &str = "NEHA_COMPUTER_UPDATE_PUBKEY";
/// The release base URL official artifacts download from.
pub const UPDATE_UPSTREAM_ENV: &str = "NEHA_COMPUTER_UPDATE_UPSTREAM";
/// Set to exactly `1` to let the Space distribute its own executable.
pub const ALLOW_TRUSTED_SPACE_BUILD_ENV: &str = "NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD";
/// Legacy alias for [`ALLOW_TRUSTED_SPACE_BUILD_ENV`].
const LEGACY_ALLOW_TRUSTED_SPACE_BUILD_ENV: &str = "NEHA_COMPUTER_ALLOW_SELF_BINARY";
/// Overrides where verified artifacts are cached on Pod-local disk.
pub const CACHE_DIR_ENV: &str = "NEHA_COMPUTER_UPDATE_CACHE_DIR";

/// The default official release assets template when `NEHA_RELEASE_BASE_URL`
/// is not compiled in; `{version}` is replaced with [`build_info::APP_VERSION`].
pub const DEFAULT_UPSTREAM_TEMPLATE: &str =
    "https://github.com/suraciii/neha/releases/download/v{version}";

/// Returns the compiled-in release upstream URL for one version.
#[must_use]
pub fn default_upstream_for_version(version: &str) -> String {
    format!("{}/download/v{version}", build_info::release_base_url())
}
/// How long a fetched upstream manifest is reused before it is fetched again.
pub const DEFAULT_MANIFEST_TTL: Duration = Duration::from_secs(5 * 60);
/// The hard total time for upstream control requests: redirects, connection,
/// headers, manifest/signature bodies, and small feed documents. It is below
/// the gateway timeout so a dead mirror becomes a clear `503`, never a `504`.
pub const DEFAULT_UPSTREAM_TIMEOUT: Duration = Duration::from_secs(12);
/// The separate total budget for a background artifact or Desktop installer
/// body download. Large packages must not inherit the control-request timeout.
pub const DEFAULT_ARTIFACT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The largest CLI archive the cache accepts, matching the daemon's cap.
pub(crate) const MAX_CLI_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
/// The largest Desktop installer the cache accepts.
pub(crate) const MAX_DESKTOP_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// The largest feed document (`latest*.yml`) held in memory.
pub(crate) const MAX_FEED_DOCUMENT_BYTES: u64 = 1024 * 1024;
/// Redirect hops one upstream request follows before it is refused.
const MAX_REDIRECTS: usize = 5;

/// Everything the distributor needs from the environment and the deployment.
pub struct ComputerUpdatesConfig {
    /// `NEHA_COMPUTER_RELEASES_DIR`, when the operator set it.
    pub releases_dir: Option<PathBuf>,
    /// The key operator manifests verify with: the operator's
    /// `NEHA_COMPUTER_UPDATE_PUBKEY`, else the built-in official key, else
    /// none, which disables the operator directory source.
    pub operator_key: Option<VerifyingKey>,
    /// The built-in official key. A custom operator key never replaces it;
    /// when the official key is not provisioned, the official source is
    /// disabled rather than trusting a different key.
    pub official_key: Option<VerifyingKey>,
    /// The release base URL official archives download from.
    pub upstream: Url,
    /// Whether the Space may pack and distribute its own executable.
    pub allow_trusted_space_build: bool,
    /// Overrides the cache directory under the Space home.
    pub cache_dir: Option<PathBuf>,
    /// The hard byte limit of the artifact cache.
    pub cache_limit: u64,
    /// How long a fetched upstream manifest stays fresh.
    pub manifest_ttl: Duration,
    /// The deployment's outbound policy every upstream hop obeys.
    pub security: SecurityPolicy,
}

/// The environment variables the distributor reads, already trimmed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ComputerUpdatesEnv {
    /// `NEHA_COMPUTER_RELEASES_DIR`
    pub releases_dir: Option<String>,
    /// `NEHA_COMPUTER_UPDATE_PUBKEY`
    pub update_pubkey: Option<String>,
    /// `NEHA_COMPUTER_UPDATE_UPSTREAM`
    pub update_upstream: Option<String>,
    /// `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD`
    pub allow_trusted_space_build: Option<String>,
    /// `NEHA_COMPUTER_UPDATE_CACHE_DIR`
    pub cache_dir: Option<String>,
}

impl ComputerUpdatesEnv {
    /// Reads the five variables; a blank value counts as unset.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    /// Reads the five variables from a caller-supplied environment lookup.
    pub(crate) fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Self {
        let raw = |lookup: &mut dyn FnMut(&str) -> Option<std::ffi::OsString>, name: &str| {
            lookup(name).and_then(|value| value.into_string().ok())
        };
        let text = |lookup: &mut dyn FnMut(&str) -> Option<std::ffi::OsString>, name: &str| {
            raw(lookup, name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let allow_trusted_space_build = match raw(&mut lookup, ALLOW_TRUSTED_SPACE_BUILD_ENV) {
            Some(value) => Some(value),
            None => match raw(&mut lookup, LEGACY_ALLOW_TRUSTED_SPACE_BUILD_ENV) {
                Some(value) => {
                    tracing::warn!(
                        legacy_env = LEGACY_ALLOW_TRUSTED_SPACE_BUILD_ENV,
                        canonical_env = ALLOW_TRUSTED_SPACE_BUILD_ENV,
                        "deprecated environment variable is set; migrate to {ALLOW_TRUSTED_SPACE_BUILD_ENV}"
                    );
                    Some(value)
                }
                None => None,
            },
        };
        Self {
            releases_dir: text(&mut lookup, RELEASES_DIR_ENV),
            update_pubkey: text(&mut lookup, UPDATE_PUBKEY_ENV),
            update_upstream: text(&mut lookup, UPDATE_UPSTREAM_ENV),
            allow_trusted_space_build,
            cache_dir: text(&mut lookup, CACHE_DIR_ENV),
        }
    }
}

impl ComputerUpdatesConfig {
    /// Reads the environment, refusing a malformed key or upstream instead
    /// of silently falling back to another source.
    pub fn from_env(security: SecurityPolicy) -> Result<Self, crate::config::ConfigError> {
        Self::from_values(&ComputerUpdatesEnv::from_env(), security)
    }

    /// Resolves the configuration from explicit values.
    pub fn from_values(
        env: &ComputerUpdatesEnv,
        security: SecurityPolicy,
    ) -> Result<Self, crate::config::ConfigError> {
        let operator_key = match env.update_pubkey.as_deref() {
            Some(value) => Some(verifying_key_from_text(value).map_err(|error| {
                crate::config::ConfigError::Invalid(format!(
                    "{UPDATE_PUBKEY_ENV} is not a valid Ed25519 public key: {error}"
                ))
            })?),
            None => official_verifying_key().ok(),
        };
        let official_key = official_verifying_key().ok();
        let default_upstream = default_upstream_for_version(build_info::APP_VERSION);
        let upstream_text = env
            .update_upstream
            .as_deref()
            .unwrap_or(default_upstream.as_str());
        let upstream = Url::parse(upstream_text).map_err(|error| {
            crate::config::ConfigError::Invalid(format!(
                "{UPDATE_UPSTREAM_ENV} is not a URL: {error}"
            ))
        })?;
        validate_upstream_url(&upstream, &security).map_err(|refusal| {
            crate::config::ConfigError::Invalid(format!(
                "{UPDATE_UPSTREAM_ENV} was refused: {refusal}"
            ))
        })?;
        let path = |value: &str| PathBuf::from(value.trim());
        Ok(Self {
            releases_dir: env.releases_dir.as_deref().map(path),
            operator_key,
            official_key,
            upstream,
            allow_trusted_space_build: env.allow_trusted_space_build.as_deref() == Some("1"),
            cache_dir: env.cache_dir.as_deref().map(path),
            cache_limit: super::cache::DEFAULT_LIMIT_BYTES,
            manifest_ttl: DEFAULT_MANIFEST_TTL,
            security,
        })
    }
}

/// Why an upstream address is refused before any connection is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamRefusal {
    /// Only HTTPS is followed; plain HTTP is always refused in production.
    NotHttps,
    /// The URL carries a user name or password.
    Credentials,
    /// The host is empty or the deployment's outbound policy refuses it.
    Host,
}

impl std::fmt::Display for UpstreamRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::NotHttps => "the upstream must be an https URL",
            Self::Credentials => "the upstream must not carry credentials",
            Self::Host => "the upstream host is refused by the outbound policy",
        })
    }
}

impl std::error::Error for UpstreamRefusal {}

/// Decides whether one upstream URL, original or a redirect target, may be
/// requested.
///
/// Every production upstream needs HTTPS. The deployment's `neha-net` policy
/// still decides whether its host may be contacted; the one plain-HTTP
/// exception is an explicitly constructed loopback fixture inside tests.
pub fn validate_upstream_url(url: &Url, security: &SecurityPolicy) -> Result<(), UpstreamRefusal> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UpstreamRefusal::Credentials);
    }
    if url.scheme() != "https" {
        return Err(UpstreamRefusal::NotHttps);
    }
    let Some(host) = url.host_str() else {
        return Err(UpstreamRefusal::Host);
    };
    if host.is_empty() || !endpoint_is_allowed(security, host, false) {
        return Err(UpstreamRefusal::Host);
    }
    Ok(())
}

/// Why an upstream request failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpstreamError {
    #[error("the update upstream address was refused: {0}")]
    Refused(#[from] UpstreamRefusal),
    #[error("the update upstream redirected {0}")]
    Redirect(&'static str),
    #[error("the update upstream request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{0}")]
    Client(String),
    #[error("the update upstream answered {0}")]
    Status(reqwest::StatusCode),
    #[error("the update upstream body is too large")]
    TooLarge,
    #[error("the update upstream exceeded its total timeout")]
    Timeout,
}

impl UpstreamError {
    /// The distributor's error for this failure; the sentence names no
    /// resolved address.
    pub(crate) fn into_update_error(self) -> UpdateError {
        UpdateError::Upstream(self.to_string())
    }
}

fn request_error(error: reqwest::Error) -> UpstreamError {
    if error.is_timeout() {
        UpstreamError::Timeout
    } else {
        UpstreamError::Http(error)
    }
}

/// The credential-free client every upstream request goes through.
///
/// The `reqwest::Client` initializes lazily on the first upstream request so a
/// Space that never fetches updates does not load native TLS roots at startup.
/// Proxy configuration is still validated eagerly in [`Upstream::build`].
pub(crate) struct Upstream {
    http: OnceLock<Result<reqwest::Client, String>>,
    security: SecurityPolicy,
    /// Test fixtures may use plain HTTP on loopback; production never sets it.
    allow_loopback_http: bool,
    /// One hard deadline for control requests, not a fresh timeout per hop.
    total_timeout: Duration,
    /// The independent total deadline for a background package body.
    artifact_timeout: Duration,
}

impl Upstream {
    pub(crate) fn new(security: SecurityPolicy) -> Result<Self, String> {
        Self::build(
            security,
            false,
            DEFAULT_UPSTREAM_TIMEOUT,
            DEFAULT_ARTIFACT_TIMEOUT,
        )
    }

    /// Builds the explicit loopback-HTTP fixture used by endpoint tests.
    #[cfg(test)]
    pub(crate) fn new_for_test(security: SecurityPolicy) -> Result<Self, String> {
        Self::build(
            security,
            true,
            DEFAULT_UPSTREAM_TIMEOUT,
            DEFAULT_ARTIFACT_TIMEOUT,
        )
    }

    /// Builds a loopback fixture with a short deadline for timeout tests.
    #[cfg(test)]
    pub(crate) fn new_for_test_with_timeout(
        security: SecurityPolicy,
        total_timeout: Duration,
    ) -> Result<Self, String> {
        Self::build(security, true, total_timeout, DEFAULT_ARTIFACT_TIMEOUT)
    }

    /// Builds a loopback fixture with independent control and body deadlines.
    #[cfg(test)]
    pub(crate) fn new_for_test_with_timeouts(
        security: SecurityPolicy,
        total_timeout: Duration,
        artifact_timeout: Duration,
    ) -> Result<Self, String> {
        Self::build(security, true, total_timeout, artifact_timeout)
    }

    fn build(
        security: SecurityPolicy,
        allow_loopback_http: bool,
        total_timeout: Duration,
        artifact_timeout: Duration,
    ) -> Result<Self, String> {
        if total_timeout.is_zero() || artifact_timeout.is_zero() {
            return Err("the update upstream timeouts must be positive".to_owned());
        }
        // Validate the outbound proxy eagerly so invalid configs still fail at
        // Space startup even though the TLS/HTTP pool initializes lazily.
        if let Some(proxy_url) = security.outbound_proxy.as_deref() {
            reqwest::Proxy::all(proxy_url).map_err(|error| {
                format!("NEHA_OUTBOUND_PROXY is not a valid proxy URL: {error}")
            })?;
        }
        Ok(Self {
            http: OnceLock::new(),
            security,
            allow_loopback_http,
            total_timeout,
            artifact_timeout,
        })
    }

    fn client(&self) -> Result<&reqwest::Client, UpstreamError> {
        let cell = self.http.get_or_init(|| {
            let builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10).min(self.total_timeout))
                .read_timeout(Duration::from_secs(30).min(self.artifact_timeout))
                .user_agent(concat!("neha-space/", env!("CARGO_PKG_VERSION")));
            let builder =
                apply_outbound_policy(builder, &self.security, false).map_err(|error| {
                    format!("NEHA_OUTBOUND_PROXY is not a valid proxy URL: {error}")
                })?;
            builder.build().map_err(|error| {
                format!("the update upstream HTTP pool could not be built: {error}")
            })
        });
        cell.as_ref()
            .map_err(|detail| UpstreamError::Client(detail.clone()))
    }

    pub(crate) fn total_timeout(&self) -> Duration {
        self.total_timeout
    }

    pub(crate) fn artifact_timeout(&self) -> Duration {
        self.artifact_timeout
    }

    fn validate_url(&self, url: &Url) -> Result<(), UpstreamRefusal> {
        if self.allow_loopback_http && url.scheme() == "http" && url_is_loopback(url) {
            if !url.username().is_empty() || url.password().is_some() {
                return Err(UpstreamRefusal::Credentials);
            }
            let Some(host) = url.host_str() else {
                return Err(UpstreamRefusal::Host);
            };
            if host.is_empty() || !endpoint_is_allowed(&self.security, host, true) {
                return Err(UpstreamRefusal::Host);
            }
            return Ok(());
        }
        validate_upstream_url(url, &self.security)
    }

    /// Sends one GET that names no credential, following at most
    /// [`MAX_REDIRECTS`] hops and validating each hop like the first.
    pub(crate) async fn get(&self, url: &Url) -> Result<reqwest::Response, UpstreamError> {
        let request = async {
            let mut current = url.clone();
            for _ in 0..=MAX_REDIRECTS {
                self.validate_url(&current)?;
                let response = self
                    .client()?
                    .get(current.clone())
                    .send()
                    .await
                    .map_err(request_error)?;
                if !response.status().is_redirection() {
                    return Ok(response);
                }
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                else {
                    return Err(UpstreamError::Redirect("without a Location"));
                };
                current = current
                    .join(location)
                    .map_err(|_| UpstreamError::Redirect("to an unusable Location"))?;
            }
            Err(UpstreamError::Redirect("too many times"))
        };
        tokio::time::timeout(self.total_timeout, request)
            .await
            .unwrap_or(Err(UpstreamError::Timeout))
    }

    /// Returns the successful response body as a stream reader.
    pub(crate) async fn get_body(&self, url: &Url) -> Result<BodyReader, UpstreamError> {
        let response = self.get(url).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(UpstreamError::Status(status));
        }
        Ok(BodyReader::new(response.bytes_stream()))
    }

    /// Returns a small document, refusing one over `max` bytes.
    pub(crate) async fn get_bytes(&self, url: &Url, max: u64) -> Result<Vec<u8>, UpstreamError> {
        let read = async {
            let response = self.get(url).await?;
            let status = response.status();
            if !status.is_success() {
                return Err(UpstreamError::Status(status));
            }
            if response.content_length().is_some_and(|length| length > max) {
                return Err(UpstreamError::TooLarge);
            }
            let mut body = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(request_error)?;
                if body.len() as u64 + chunk.len() as u64 > max {
                    return Err(UpstreamError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };
        tokio::time::timeout(self.total_timeout, read)
            .await
            .unwrap_or(Err(UpstreamError::Timeout))
    }
}

/// A `reqwest` body as an [`AsyncRead`], so the cache can hash and write it
/// through the same path as a file on disk.
pub(crate) struct BodyReader {
    stream: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    chunk: Option<Bytes>,
}

impl BodyReader {
    fn new(stream: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static) -> Self {
        Self {
            stream: Box::pin(stream),
            chunk: None,
        }
    }
}

impl AsyncRead for BodyReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            if let Some(chunk) = &mut self.chunk
                && !chunk.is_empty()
            {
                let amount = chunk.len().min(buffer.remaining());
                buffer.put_slice(&chunk.split_to(amount));
                return Poll::Ready(Ok(()));
            }
            match self.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => self.chunk = Some(chunk),
                Poll::Ready(Some(Err(error))) => {
                    return Poll::Ready(Err(std::io::Error::other(error)));
                }
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// A file (or any reader) as a byte stream, so a cached artifact streams
/// to its downloader without being held in memory.
pub(crate) struct ReadStream<R> {
    reader: R,
    buffer: Vec<u8>,
}

impl<R> ReadStream<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            buffer: vec![0_u8; 64 * 1024],
        }
    }
}

impl<R: AsyncRead + Unpin> Stream for ReadStream<R> {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        let mut buffer = ReadBuf::new(&mut this.buffer);
        match Pin::new(&mut this.reader).poll_read(cx, &mut buffer) {
            Poll::Ready(Ok(())) => {
                let filled = buffer.filled().len();
                Poll::Ready(
                    (filled > 0).then(|| Ok(Bytes::copy_from_slice(&this.buffer[..filled]))),
                )
            }
            Poll::Ready(Err(error)) => Poll::Ready(Some(Err(error))),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// A release manifest together with the proof it came from its source.
#[derive(Debug)]
pub(crate) struct SignedRelease {
    pub kind: UpdateSourceKind,
    pub manifest: ReleaseManifest,
    /// `None` only for the Space's own build.
    pub signature: Option<String>,
}

impl SignedRelease {
    /// The cache namespace this release's artifacts live under.
    pub(crate) fn namespace(&self) -> String {
        let kind = match self.kind {
            UpdateSourceKind::Official => "official",
            UpdateSourceKind::Operator => "operator",
            UpdateSourceKind::TrustedSpaceBuild => "trusted_space_build",
        };
        format!(
            "{kind}/{}/{}",
            self.manifest.version, self.manifest.build_id
        )
    }

    /// The cache key of one artifact, bound to its manifest digest so a
    /// re-signed release never reuses older bytes.
    pub(crate) fn artifact_key(
        &self,
        target_triple: &str,
        kind: &str,
        artifact: &ReleaseArtifact,
    ) -> CacheKey {
        CacheKey(format!(
            "{}/{target_triple}/{kind}/{}",
            self.namespace(),
            artifact.sha256
        ))
    }

    /// The transport envelope `GET /api/computer/update/manifest` serves.
    ///
    /// Only CLI archive keys reach the download map: the Desktop feed's
    /// `desktop/*` entries live behind the ticketed desktop feed endpoint, and
    /// the `client/*` installers behind the public download routes, so callers
    /// never bypass ticket verification or pull a desktop package into the
    /// CLI cache. The signed manifest itself is still served verbatim, since
    /// its signature covers every entry.
    pub(crate) fn envelope(&self) -> UpdateManifestResponse {
        let prefix = ARTIFACT_PATH_PREFIX.trim_end_matches('/');
        let artifacts = self
            .manifest
            .artifacts
            .iter()
            .filter(|(key, _)| {
                key.split_once('/')
                    .is_some_and(|(target, kind)| super::is_cli_artifact(target, kind))
            })
            .map(|(key, _)| (key.clone(), format!("{prefix}/{key}")))
            .collect();
        UpdateManifestResponse {
            source_kind: self.kind,
            manifest: self.manifest.clone(),
            signature: self.signature.clone(),
            artifacts,
        }
    }
}

/// Parses and verifies a manifest against `key`, refusing it as `kind`'s
/// source when anything about it fails.
pub(crate) fn verify_signed(
    manifest_bytes: &[u8],
    signature: &str,
    key: &VerifyingKey,
    kind: UpdateSourceKind,
) -> Result<SignedRelease, UpdateError> {
    let manifest = parse_manifest(manifest_bytes).map_err(|error: ManifestError| {
        UpdateError::Source(format!("the manifest is malformed: {error}"))
    })?;
    verify_manifest(&manifest, signature, key).map_err(|error: ManifestError| {
        UpdateError::Source(format!("the manifest did not verify: {error}"))
    })?;
    if manifest.version != build_info::APP_VERSION {
        return Err(UpdateError::Source(format!(
            "the manifest version {} does not match this Space's version {}",
            manifest.version,
            build_info::APP_VERSION
        )));
    }
    Ok(SignedRelease {
        kind,
        manifest,
        signature: Some(signature.to_owned()),
    })
}

/// The operator's releases directory.
pub(crate) struct Operator {
    dir: PathBuf,
    key: VerifyingKey,
}

impl Operator {
    pub(crate) fn new(dir: PathBuf, key: VerifyingKey) -> Self {
        Self { dir, key }
    }

    /// Reads and verifies `manifest.json` and its signature.
    ///
    /// The files are read on every call: an operator drops a new release
    /// into the directory and the Space picks it up without a restart.
    pub(crate) fn load(&self) -> Result<SignedRelease, UpdateError> {
        let manifest = std::fs::read(self.dir.join("manifest.json")).map_err(|error| {
            UpdateError::Source(format!("the operator manifest cannot be read: {error}"))
        })?;
        let signature =
            std::fs::read_to_string(self.dir.join("manifest.json.sig")).map_err(|error| {
                UpdateError::Source(format!(
                    "the operator manifest signature cannot be read: {error}"
                ))
            })?;
        verify_signed(&manifest, &signature, &self.key, UpdateSourceKind::Operator)
    }

    /// The path of one file the manifest or feed names; the manifest
    /// validator already refused every file name that could leave the
    /// directory, and the feed whitelist allows bare names only.
    pub(crate) fn file_path(&self, filename: &str) -> PathBuf {
        self.dir.join(filename)
    }

    /// The releases directory, which namespaces its feed files.
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

/// The last fetched upstream manifest and when, or the failure kept for
/// the same TTL so a poll never turns into an upstream request storm.
type CachedManifest = Option<(Instant, Result<Arc<SignedRelease>, UpdateError>)>;

/// The official release assets behind `NEHA_COMPUTER_UPDATE_UPSTREAM`.
pub(crate) struct Official {
    base: Url,
    key: VerifyingKey,
    http: Upstream,
    ttl: Duration,
    cached: Mutex<CachedManifest>,
}

impl Official {
    pub(crate) fn new(base: Url, key: VerifyingKey, http: Upstream, ttl: Duration) -> Self {
        let mut base = base;
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        Self {
            base,
            key,
            http,
            ttl,
            cached: Mutex::new(None),
        }
    }

    pub(crate) fn http(&self) -> &Upstream {
        &self.http
    }

    /// The release base URL, which namespaces its feed files.
    pub(crate) fn base(&self) -> &Url {
        &self.base
    }

    /// The URL of one archive or feed document behind the release base.
    pub(crate) fn file_url(&self, filename: &str) -> Result<Url, UpdateError> {
        self.base.join(filename).map_err(|error| {
            UpdateError::Source(format!("the upstream file URL is unusable: {error}"))
        })
    }

    /// Returns a still-fresh manifest without starting or waiting for a
    /// network request. `load` holds this mutex across its single flight, so a
    /// cold artifact poll must use `try_lock` and answer `202` immediately.
    pub(crate) fn cached(&self) -> Option<Result<Arc<SignedRelease>, UpdateError>> {
        let cached = self.cached.try_lock().ok()?;
        cached.as_ref().and_then(|(fetched_at, result)| {
            (fetched_at.elapsed() < self.ttl).then(|| result.clone())
        })
    }

    /// Fetches and verifies the upstream manifest, reusing it for the TTL.
    ///
    /// The guard is held across the fetch, so concurrent callers share one
    /// request.
    pub(crate) async fn load(&self) -> Result<Arc<SignedRelease>, UpdateError> {
        let mut cached = self.cached.lock().await;
        if let Some((fetched_at, result)) = cached.as_ref()
            && fetched_at.elapsed() < self.ttl
        {
            return result.clone();
        }
        let result = tokio::time::timeout(self.http.total_timeout(), self.fetch())
            .await
            .unwrap_or_else(|_| Err(UpdateError::Upstream(UpstreamError::Timeout.to_string())))
            .map(Arc::new);
        *cached = Some((Instant::now(), result.clone()));
        result
    }

    async fn fetch(&self) -> Result<SignedRelease, UpdateError> {
        let manifest_url = self.file_url("manifest.json")?;
        let signature_url = self.file_url("manifest.json.sig")?;
        let manifest = self
            .http
            .get_bytes(&manifest_url, MAX_FEED_DOCUMENT_BYTES)
            .await
            .map_err(UpstreamError::into_update_error)?;
        let signature = self
            .http
            .get_bytes(&signature_url, 64 * 1024)
            .await
            .map_err(UpstreamError::into_update_error)?;
        let signature = String::from_utf8(signature).map_err(|_| {
            UpdateError::Source("the official manifest signature is not text".to_owned())
        })?;
        verify_signed(&manifest, &signature, &self.key, UpdateSourceKind::Official)
    }
}

/// Where the Space's own executable lives and which Computers may receive it.
#[derive(Clone)]
pub(crate) struct TrustedSpaceBuild {
    target_triple: String,
    exe: PathBuf,
}

/// What packing the Space's executable produced before the cache verifies it.
pub(crate) struct PackedTrustedSpaceBuild {
    pub(crate) target_triple: String,
    pub(crate) incoming: PathBuf,
    pub(crate) filename: String,
    pub(crate) build_id: String,
    pub(crate) published_at: String,
}

impl TrustedSpaceBuild {
    pub(crate) fn new(target_triple: String, exe: PathBuf) -> Self {
        Self { target_triple, exe }
    }

    /// Packs the executable into a deterministic `tar.gz` beside the cache.
    ///
    /// The archive mirrors the official layout, `neha-{version}-{target}/neha`
    /// with mode `0755`, so the daemon extracts both the same way. The gzip
    /// header carries no name or time, so the same executable always packs to
    /// the same bytes and the cache key `(build id, executable mtime)` names
    /// exactly one archive.
    pub(crate) fn pack(
        &self,
        cache: &ArtifactCache,
    ) -> Result<PackedTrustedSpaceBuild, UpdateError> {
        let unreadable = || {
            UpdateError::Source(
                "the Space executable cannot be read, so its own build cannot be packed".to_owned(),
            )
        };
        let metadata = std::fs::metadata(&self.exe).map_err(|_| unreadable())?;
        let modified = metadata.modified().map_err(|_| unreadable())?;
        let mtime = modified
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let build_id = match build_info::build_id() {
            Some(id) => id.to_owned(),
            None => {
                let (exe_digest, _) = digest_file(&self.exe).map_err(|_| unreadable())?;
                format!("self-{}", &exe_digest[..12])
            }
        };
        let filename = format!("neha-self-{build_id}-{}.tar.gz", self.target_triple);
        let incoming = cache.incoming_path();
        let pack = || -> std::io::Result<()> {
            let output = std::fs::File::create(&incoming)?;
            let gzip = GzBuilder::new().mtime(0).write(output, Compression::fast());
            let mut archive = tar::Builder::new(gzip);
            let mut header = tar::Header::new_gnu();
            header.set_size(metadata.len());
            header.set_mode(0o755);
            header.set_mtime(mtime);
            header.set_uid(0);
            header.set_gid(0);
            header.set_entry_type(tar::EntryType::Regular);
            let mut executable = std::fs::File::open(&self.exe)?;
            let binary = if cfg!(windows) { "neha.exe" } else { "neha" };
            let entry = format!(
                "neha-{}-{}/{binary}",
                build_info::APP_VERSION,
                self.target_triple
            );
            archive.append_data(&mut header, &entry, &mut executable)?;
            archive.into_inner()?.finish()?;
            Ok(())
        };
        pack().map_err(|error| {
            UpdateError::Source(format!("the Space executable could not be packed: {error}"))
        })?;
        Ok(PackedTrustedSpaceBuild {
            target_triple: self.target_triple.clone(),
            incoming,
            filename,
            build_id,
            published_at: neha::time::Timestamp::from_microseconds(
                i64::try_from(mtime.saturating_mul(1_000_000)).unwrap_or(i64::MAX),
            )
            .unwrap_or(neha::time::Timestamp::UNIX_EPOCH)
            .to_string(),
        })
    }
}

/// The digest and size of a packed archive, read in one pass.
pub(crate) fn digest_file(path: &std::path::Path) -> std::io::Result<(String, u64)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((digest, size))
}

/// Builds the trusted Space build release around the archive the pack wrote.
pub(crate) fn trusted_space_build_release(
    packed: &PackedTrustedSpaceBuild,
    artifact: &ReleaseArtifact,
) -> SignedRelease {
    let mut artifacts = std::collections::BTreeMap::new();
    artifacts.insert(
        format!("{}/{}", packed.target_triple, CLI_ARTIFACT_KIND),
        artifact.clone(),
    );
    SignedRelease {
        kind: UpdateSourceKind::TrustedSpaceBuild,
        manifest: ReleaseManifest {
            version: build_info::APP_VERSION.to_owned(),
            build_id: packed.build_id.clone(),
            channel_version: CHANNEL_VERSION,
            min_channel_version: MIN_CHANNEL_VERSION,
            published_at: packed.published_at.clone(),
            artifacts,
        },
        signature: None,
    }
}

/// The digest the manifest names for one artifact, as the cache checks it.
pub(crate) fn expected_of(artifact: &ReleaseArtifact) -> Expected {
    Expected {
        sha256: artifact.sha256.clone(),
        size: artifact.size,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BodyReader, ComputerUpdatesConfig, ComputerUpdatesEnv, DEFAULT_MANIFEST_TTL,
        DEFAULT_UPSTREAM_TEMPLATE, Official, UpdateError, Upstream, UpstreamRefusal,
        validate_upstream_url,
    };
    use bytes::Bytes;
    use ed25519_dalek::SigningKey;
    use neha_crypto::release_manifest::{
        ReleaseArtifact, ReleaseManifest, UpdateSourceKind, canonical_manifest_bytes,
        official_verifying_key, sign_manifest,
    };
    use neha_net::net::SecurityPolicy;
    use reqwest::Url;
    use std::collections::BTreeMap;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn production_upstreams_always_need_https_and_private_literals_need_policy_permission() {
        let local = SecurityPolicy::default();
        let strict = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };
        assert!(
            validate_upstream_url(
                &url("https://github.com/suraciii/neha/releases/download/v1/"),
                &local
            )
            .is_ok()
        );
        assert!(validate_upstream_url(&url("https://mirror.example.com"), &strict).is_ok());
        assert_eq!(
            validate_upstream_url(&url("http://github.com/x"), &local),
            Err(UpstreamRefusal::NotHttps)
        );
        for loopback in [
            "http://127.0.0.1:8080/releases",
            "http://[::1]:8080/",
            "http://localhost:8080/",
        ] {
            assert_eq!(
                validate_upstream_url(&url(loopback), &local),
                Err(UpstreamRefusal::NotHttps),
                "production configuration cannot enable plain HTTP, even on loopback"
            );
        }
        assert_eq!(
            validate_upstream_url(&url("https://user:pass@mirror.example.com/"), &local),
            Err(UpstreamRefusal::Credentials)
        );
        assert_eq!(
            validate_upstream_url(&url("https://10.0.0.5/releases"), &strict),
            Err(UpstreamRefusal::Host),
            "a private literal is refused before DNS under a strict policy"
        );
        assert_eq!(
            validate_upstream_url(&url("https://169.254.169.254/latest"), &strict),
            Err(UpstreamRefusal::Host)
        );
    }

    #[test]
    fn the_environment_shapes_the_config_and_a_bad_key_fails_closed() {
        let local = SecurityPolicy::default();
        let base = ComputerUpdatesEnv::default();
        let config = ComputerUpdatesConfig::from_values(&base, local.clone()).unwrap();
        assert_eq!(
            config.upstream.as_str(),
            DEFAULT_UPSTREAM_TEMPLATE.replace("{version}", neha::build_info::APP_VERSION)
        );
        assert!(!config.allow_trusted_space_build);
        assert!(config.releases_dir.is_none());
        assert_eq!(config.official_key, official_verifying_key().ok());

        let env = ComputerUpdatesEnv {
            releases_dir: Some(" /srv/neha-releases ".to_owned()),
            update_pubkey: Some("not-a-key".to_owned()),
            update_upstream: Some("https://mirror.example.com/releases".to_owned()),
            allow_trusted_space_build: Some("1".to_owned()),
            cache_dir: Some("/tmp/cache".to_owned()),
        };
        assert!(
            ComputerUpdatesConfig::from_values(&env, local.clone()).is_err(),
            "a malformed key is a configuration error, never a silent fallback"
        );
        let env = ComputerUpdatesEnv {
            update_pubkey: None,
            ..env.clone()
        };
        let config = ComputerUpdatesConfig::from_values(&env, local.clone()).unwrap();
        assert!(config.allow_trusted_space_build);
        assert_eq!(
            config.releases_dir.as_deref(),
            Some(std::path::Path::new("/srv/neha-releases"))
        );
        assert_eq!(
            config.cache_dir.as_deref(),
            Some(std::path::Path::new("/tmp/cache"))
        );
        let custom = SigningKey::from_bytes(&[11_u8; 32]);
        let custom_public = custom
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let custom_env = ComputerUpdatesEnv {
            update_pubkey: Some(custom_public),
            ..env.clone()
        };
        let custom_config = ComputerUpdatesConfig::from_values(&custom_env, local.clone()).unwrap();
        assert_eq!(
            custom_config.operator_key.map(|key| key.to_bytes()),
            Some(custom.verifying_key().to_bytes()),
            "the configured key belongs to the operator source"
        );
        assert_eq!(
            custom_config.official_key,
            official_verifying_key().ok(),
            "an operator key never replaces the built-in official key"
        );
        let strict = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };
        let private_env = ComputerUpdatesEnv {
            update_upstream: Some("https://10.0.0.5/releases".to_owned()),
            ..env.clone()
        };
        assert!(
            ComputerUpdatesConfig::from_values(&private_env, strict).is_err(),
            "a private literal is refused under the strict outbound policy"
        );
        let loopback_env = ComputerUpdatesEnv {
            update_upstream: Some("http://127.0.0.1:9/releases".to_owned()),
            ..env
        };
        assert!(
            ComputerUpdatesConfig::from_values(&loopback_env, local.clone()).is_err(),
            "the production environment cannot enable the test-only loopback fixture"
        );
        let env = ComputerUpdatesEnv {
            allow_trusted_space_build: Some("true".to_owned()),
            ..ComputerUpdatesEnv::default()
        };
        assert!(
            !ComputerUpdatesConfig::from_values(&env, local)
                .unwrap()
                .allow_trusted_space_build
        );
    }

    #[test]
    fn an_upstream_without_a_trailing_slash_keeps_its_release_version_path() {
        let official = Official::new(
            url("https://github.com/suraciii/neha/releases/download/v2026.12.1"),
            SigningKey::from_bytes(&[7_u8; 32]).verifying_key(),
            Upstream::new(SecurityPolicy::default()).unwrap(),
            DEFAULT_MANIFEST_TTL,
        );
        assert_eq!(
            official.file_url("manifest.json").unwrap().as_str(),
            "https://github.com/suraciii/neha/releases/download/v2026.12.1/manifest.json"
        );
    }

    #[test]
    fn a_signed_manifest_for_another_space_version_is_refused() {
        let key = SigningKey::from_bytes(&[7_u8; 32]);
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "x86_64-unknown-linux-gnu/cli".to_owned(),
            ReleaseArtifact {
                filename: "neha.tar.gz".to_owned(),
                sha256: "ab".repeat(32),
                size: 10,
            },
        );
        let manifest = ReleaseManifest {
            version: "0.0.0".to_owned(),
            build_id: "other".to_owned(),
            channel_version: 29,
            min_channel_version: 27,
            published_at: "2026-12-22T00:00:00Z".to_owned(),
            artifacts,
        };
        let bytes = canonical_manifest_bytes(&manifest).unwrap();
        let signature = sign_manifest(&manifest, &key).unwrap();
        assert!(
            matches!(
                super::verify_signed(
                    &bytes,
                    &signature,
                    &key.verifying_key(),
                    UpdateSourceKind::Official,
                ),
                Err(UpdateError::Source(_))
            ),
            "a valid signature cannot make another release this Space's target",
        );
    }

    #[tokio::test]
    async fn a_body_reader_streams_every_chunk_in_order() {
        use tokio::io::AsyncReadExt as _;
        let chunks = vec![
            Ok(Bytes::from_static(b"ab")),
            Ok(Bytes::from_static(b"cde")),
            Ok(Bytes::from_static(b"")),
            Ok(Bytes::from_static(b"f")),
        ];
        let mut reader = BodyReader::new(futures_util::stream::iter(chunks));
        let mut output = Vec::new();
        reader.read_to_end(&mut output).await.unwrap();
        assert_eq!(output, b"abcdef");
    }

    #[test]
    fn the_envelope_names_every_artifact_with_its_same_origin_path() {
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "x86_64-unknown-linux-gnu/cli".to_owned(),
            ReleaseArtifact {
                filename: "neha.tar.gz".to_owned(),
                sha256: "ab".repeat(32),
                size: 10,
            },
        );
        let release = super::SignedRelease {
            kind: UpdateSourceKind::Operator,
            manifest: ReleaseManifest {
                version: "2026.12.1".to_owned(),
                build_id: "abc".to_owned(),
                channel_version: 29,
                min_channel_version: 27,
                published_at: "2026-12-22T00:00:00Z".to_owned(),
                artifacts,
            },
            signature: Some("sig".to_owned()),
        };
        let envelope = release.envelope();
        assert_eq!(
            envelope
                .artifacts
                .get("x86_64-unknown-linux-gnu/cli")
                .unwrap(),
            "/api/computer/update/artifact/x86_64-unknown-linux-gnu/cli"
        );
        assert_eq!(envelope.source_kind, UpdateSourceKind::Operator);
        assert_eq!(
            release.namespace(),
            "operator/2026.12.1/abc",
            "the namespace names the release and nothing that could touch a path"
        );
    }
}
