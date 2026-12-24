//! The self-update engine a Local Computer's daemon and `neha update` share.
//!
//! The engine never trusts the Space. It fetches the manifest envelope the
//! update names from the paired Space, verifies the release signature with
//! the built-in official key (or, only when the owner opted in, accepts the
//! Space's own build against the digest the update pinned), checks the bytes
//! it downloads against the manifest's digest and the request's pin, extracts
//! exactly one plain `neha` executable from the archive, and runs
//! `neha.new --version` before anything replaces the running binary. A failure
//! at any step removes every temporary file and leaves the current executable
//! untouched.
//!
//! [`UpdateEngine::install`] then records the pending update and swaps the
//! new executable into place; [`exec_into_current`] replaces the running
//! process with it on Unix (same process, so a `systemd` `Type=simple` service
//! keeps its process) and relaunches it detached on Windows. The record that
//! lets the next start confirm the update or roll back is
//! `PendingUpdate`.

use std::fs::{File, OpenOptions, TryLockError};
use std::future::Future;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::pin::pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use futures_util::StreamExt as _;
use neha::computer::UpdateStage;
use neha_crypto::release_manifest::{
    ManifestError, ReleaseArtifact, ReleaseManifest, UpdateManifestResponse, UpdateSourceKind,
    verify_manifest, verify_official_manifest, verifying_key_from_text,
};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

use super::config::{Config, resolve_localhost_subdomain};
use super::update_pending::PendingUpdate;

/// The largest release artifact the engine downloads.
pub const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

/// How long the new executable has to answer `--version` before it is refused.
pub const PRERUN_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest an update waits for the Space to prepare its release source
/// (`202 Accepted` while fetching the signed manifest).
pub const MAX_MANIFEST_WARMUP: Duration = Duration::from_secs(10 * 60);

/// The longest an update waits for the Space to prepare a release artifact
/// (`202 Accepted` with `Retry-After`) before it gives up. This exceeds the
/// Space's fifteen-minute background body budget with margin.
pub const MAX_WARMUP: Duration = Duration::from_secs(20 * 60);

/// The most manifest requests one update makes while a Space prepares its
/// release source. The wall-clock warm-up bound remains authoritative.
pub const MAX_MANIFEST_ATTEMPTS: usize = 200;

/// The longest an update waits for active Runs to finish before it gives up.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The environment variable that makes this machine trust the Space's own
/// build (`source_kind == self_binary`).
pub const TRUST_SPACE_BUILDS_ENV: &str = "NEHA_COMPUTER_TRUST_SPACE_BUILDS";

/// The environment variable that names an operator release's Ed25519 public
/// key. A Computer must use the same key as the Space that verified the
/// operator manifest. An unset key falls back to the built-in official key.
pub const UPDATE_PUBKEY_ENV: &str = "NEHA_COMPUTER_UPDATE_PUBKEY";

/// The artifact kind, in a release manifest, this engine installs.
const ARTIFACT_KIND: &str = "cli";

/// The largest manifest envelope the engine reads.
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The whole download of one artifact, however slow the link.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(3);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// One update request, as an [`ApplyUpdate`](crate::HostFrame::ApplyUpdate)
/// frame names it or as `neha update` implies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRequest {
    /// The id the Space assigned; every progress frame names it.
    pub request_id: String,
    /// The release version the Space wants this Computer to run.
    pub target_version: String,
    /// The build the target release names, when it carries one.
    pub target_build_id: Option<String>,
    /// The same-origin relative path of the manifest envelope.
    pub manifest_path: String,
    /// The artifact digest the Space pinned, when it did.
    pub expected_sha256: Option<String>,
}

impl UpdateRequest {
    /// Builds a request from an `ApplyUpdate` frame's fields, refusing a
    /// manifest path that is not same-origin relative or a pin that is not a
    /// SHA-256 digest.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError::Refused`] for an empty id or version, an absolute
    /// or escaping manifest path, or a malformed pin.
    pub fn new(
        request_id: String,
        target_version: String,
        target_build_id: Option<String>,
        manifest_path: String,
        expected_sha256: Option<String>,
    ) -> Result<Self, UpdateError> {
        if request_id.trim().is_empty() {
            return Err(UpdateError::Refused(
                "the update request carries no id".to_owned(),
            ));
        }
        if target_version.trim().is_empty() {
            return Err(UpdateError::Refused(
                "the update request names no target version".to_owned(),
            ));
        }
        if !is_same_origin_relative(&manifest_path) {
            return Err(UpdateError::Refused(format!(
                "the manifest path {} is not a same-origin relative path",
                manifest_path
            )));
        }
        if let Some(pin) = expected_sha256.as_deref()
            && !is_sha256_hex(pin)
        {
            return Err(UpdateError::Refused(
                "the update request pins a digest that is not SHA-256 hex".to_owned(),
            ));
        }
        Ok(Self {
            request_id,
            target_version,
            target_build_id,
            manifest_path,
            expected_sha256,
        })
    }
}

/// Whether `path` is a relative path on the Space's own origin: it starts
/// with a single `/`, carries no scheme, no backslash, no control character,
/// and no `..` segment.
#[must_use]
pub fn is_same_origin_relative(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.contains("://")
        && !path
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        && !path.split('/').any(|segment| segment == "..")
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// The paired Space an update is fetched from.
#[derive(Clone)]
pub struct SpaceSource {
    /// The Space origin every update path is resolved against.
    pub space_url: String,
    /// The pairing key of the Space, recorded with a pending update.
    pub space_key: String,
    /// The Computer's bearer token for the update endpoints.
    pub token: String,
    /// The gate cookie a direct pairing's local bridge requires, when the
    /// Space is served through one.
    pub bridge_cookie: Option<String>,
}

impl std::fmt::Debug for SpaceSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SpaceSource")
            .field("space_url", &self.space_url)
            .field("space_key", &self.space_key)
            .field("token", &"[redacted]")
            .field(
                "bridge_cookie",
                &self.bridge_cookie.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

impl SpaceSource {
    /// The source for one saved pairing.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        Self {
            space_url: config.space_url.clone(),
            space_key: config.space_key.clone(),
            token: config.token.clone(),
            bridge_cookie: config
                .bridge_cookie_for_url(&config.space_url)
                .map(str::to_owned),
        }
    }

    fn client(&self) -> Result<reqwest::Client, UpdateError> {
        resolve_localhost_subdomain(reqwest::Client::builder(), &self.space_url)
            // The bearer token goes to the Space's own origin only: a redirect
            // or a proxy would hand it to someone else.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|error| {
                UpdateError::Transport(format!("cannot build the update client: {error}"))
            })
    }

    /// The absolute URL of a same-origin relative `path`.
    fn url(&self, path: &str) -> Result<reqwest::Url, UpdateError> {
        if !is_same_origin_relative(path) {
            return Err(UpdateError::Refused(format!(
                "the path {path} is not a same-origin relative path"
            )));
        }
        let base = reqwest::Url::parse(&self.space_url)
            .map_err(|_| UpdateError::Refused("the paired Space URL is not usable".to_owned()))?;
        let url = base
            .join(path)
            .map_err(|_| UpdateError::Refused(format!("the path {path} cannot be resolved")))?;
        if url.origin() != base.origin() || !url.username().is_empty() {
            return Err(UpdateError::Refused(format!(
                "the path {path} leaves the Space's origin"
            )));
        }
        Ok(url)
    }

    async fn get(
        &self,
        client: &reqwest::Client,
        url: &reqwest::Url,
        timeout: Duration,
    ) -> Result<reqwest::Response, UpdateError> {
        let mut request = client
            .get(url.clone())
            .bearer_auth(&self.token)
            .timeout(timeout);
        if let Some(cookie) = &self.bridge_cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request
            .send()
            .await
            .map_err(|error| transport("the Space could not be reached", &error))
    }
}

fn transport(what: &str, error: &reqwest::Error) -> UpdateError {
    // The URL may carry a bridge cookie or a ticket-shaped path; it never
    // reaches a report or a log.
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(url.as_str(), "<url>");
    }
    UpdateError::Transport(format!("{what}: {text}"))
}

/// The local trust roots and opt-ins used to verify an update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustPolicy {
    /// Accept `source_kind == self_binary` when the update pins its digest.
    pub trust_space_builds: bool,
    /// The configured operator key. `None` means no operator key was set and
    /// the built-in official key is the fallback; a present but invalid key
    /// refuses operator manifests instead of silently changing trust roots.
    operator_verifying_key: Option<Result<String, ManifestError>>,
}

impl TrustPolicy {
    /// Reads the policy from the environment a daemon runs with.
    #[must_use]
    pub fn from_env() -> Self {
        let operator_verifying_key = std::env::var_os(UPDATE_PUBKEY_ENV).and_then(|value| {
            let text = value
                .to_str()
                .map(str::to_owned)
                .ok_or(ManifestError::VerifyingKeyInvalid);
            (!text.as_deref().is_ok_and(|value| value.trim().is_empty())).then_some(text)
        });
        Self {
            trust_space_builds: std::env::var(TRUST_SPACE_BUILDS_ENV)
                .is_ok_and(|value| value.trim() == "1"),
            operator_verifying_key,
        }
    }

    /// Adds an explicit command-line opt-in without discarding the keys read
    /// from the environment.
    #[must_use]
    pub fn with_trust_space_builds(mut self, enabled: bool) -> Self {
        self.trust_space_builds |= enabled;
        self
    }
}

/// One progress report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The stage the update has reached.
    pub stage: UpdateStage,
    /// How far a transfer has progressed, from 0 to 100, when known.
    pub progress_pct: Option<u8>,
    /// A short human-readable detail.
    pub message: Option<String>,
}

impl Progress {
    fn stage(stage: UpdateStage) -> Self {
        Self {
            stage,
            progress_pct: None,
            message: None,
        }
    }
}

/// Where an update reports its progress.
pub trait ProgressSink: Send + Sync {
    /// Receives one report; the update continues whatever the sink does.
    fn progress(&self, progress: Progress);
}

/// Why an update did not happen.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// The request or the Space's answer broke a rule this Computer never
    /// bends, such as an unsigned release or an escaping path.
    #[error("{0}")]
    Refused(String),
    /// A signature or digest did not verify.
    #[error("{0}")]
    Verification(String),
    /// The archive did not hold exactly one plain executable.
    #[error("{0}")]
    Artifact(String),
    /// The new executable did not answer `--version` in time.
    #[error("{0}")]
    Prerun(String),
    /// The Space could not be reached or answered with something else.
    #[error("{0}")]
    Transport(String),
    /// An active Run did not finish in time.
    #[error("{0}")]
    Busy(String),
    /// The executable could not be replaced or restarted.
    #[error("{0}")]
    Install(String),
    /// The update was stopped before it finished.
    #[error("{0}")]
    Cancelled(String),
}

/// The bounds the engine works within; production uses [`Limits::default`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The largest artifact accepted.
    pub max_artifact_bytes: u64,
    /// How long `neha.new --version` may run.
    pub prerun_timeout: Duration,
    /// The longest to poll a `202 Accepted` manifest.
    pub max_manifest_warmup: Duration,
    /// The longest to poll a `202 Accepted` artifact.
    pub max_warmup: Duration,
    /// The wait when a `202` names no `Retry-After`.
    pub retry_after_default: Duration,
    /// The longest a single `Retry-After` may wait.
    pub max_retry_after: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_artifact_bytes: MAX_ARTIFACT_BYTES,
            prerun_timeout: PRERUN_TIMEOUT,
            max_manifest_warmup: MAX_MANIFEST_WARMUP,
            max_warmup: MAX_WARMUP,
            retry_after_default: DEFAULT_RETRY_AFTER,
            max_retry_after: MAX_RETRY_AFTER,
        }
    }
}

/// The release an update resolved to, verified and ready to download.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// Which source served the release.
    pub source_kind: UpdateSourceKind,
    /// The verified release manifest.
    pub manifest: ReleaseManifest,
    /// The manifest key of this Computer's artifact, `"{target}/{kind}"`.
    pub artifact_key: String,
    /// The artifact this Computer installs.
    pub artifact: ReleaseArtifact,
    /// The absolute same-origin URL the artifact downloads from.
    pub download_url: reqwest::Url,
}

/// What `neha update --check` found; nothing was written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    /// The version this executable runs.
    pub current_version: String,
    /// The build this executable carries, when it has one.
    pub current_build_id: Option<String>,
    /// The version the Space serves.
    pub target_version: String,
    /// The build the Space serves.
    pub target_build_id: String,
    /// Which source serves the release.
    pub source_kind: UpdateSourceKind,
    /// The manifest key of this Computer's artifact.
    pub artifact_key: String,
    /// The digest the downloaded bytes must have.
    pub artifact_sha256: String,
    /// The size the downloaded bytes must have.
    pub artifact_size: u64,
    /// Whether the target differs from the running build.
    pub update_needed: bool,
}

/// A verified executable beside the current one, ready to be installed.
///
/// Dropping it without installing removes the staged files.
#[derive(Debug)]
pub struct Prepared {
    /// The release the executable came from.
    pub resolved: Resolved,
    /// The verified executable, ready to replace the current one.
    pub new_exe: PathBuf,
    /// Staged sibling `ui/` directory, when a sibling `ui/` exists beside
    /// `current_exe` and the release archive contained `ui/` assets.
    new_ui_dir: Option<PathBuf>,
    /// The downloaded archive, removed on install.
    download: PathBuf,
    keep: bool,
    /// Held until the executable is installed, so two updaters cannot share
    /// `neha.new` or `neha.prev`.
    _lock: Option<UpdaterLock>,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.new_exe);
            let _ = std::fs::remove_file(&self.download);
            if let Some(ui_dir) = &self.new_ui_dir {
                let _ = std::fs::remove_dir_all(ui_dir);
            }
        }
    }
}

/// An installed update: the executable is replaced and the record is written.
#[derive(Debug)]
pub struct Installed {
    /// The previous executable, kept until the new one confirms.
    pub backup_path: PathBuf,
    /// The record the next start reads.
    pub pending: PendingUpdate,
    /// The operating system releases this lock if the process crashes.
    _lock: UpdaterLock,
}

/// The machine-wide updater lock. The file stays in place; its OS lock is
/// released automatically when the owning process exits.
#[derive(Debug)]
struct UpdaterLock {
    _file: File,
}

impl UpdaterLock {
    fn acquire(computer_home: &Path) -> Result<Self, UpdateError> {
        std::fs::create_dir_all(computer_home).map_err(|error| {
            UpdateError::Install(format!("cannot create the Computer home: {error}"))
        })?;
        let path = computer_home.join("updater.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            UpdateError::Install(format!("cannot open the updater lock: {error}"))
        })?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(UpdateError::Refused(
                "another Neha update is already in progress".to_owned(),
            )),
            Err(TryLockError::Error(error)) => Err(UpdateError::Install(format!(
                "cannot lock the updater: {error}"
            ))),
        }
    }
}

type Verify =
    std::sync::Arc<dyn Fn(&ReleaseManifest, &str) -> Result<(), ManifestError> + Send + Sync>;

/// The shared self-update engine.
#[derive(Clone)]
pub struct UpdateEngine {
    source: SpaceSource,
    current_exe: PathBuf,
    computer_home: PathBuf,
    target_triple: String,
    trust: TrustPolicy,
    limits: Limits,
    verify: Verify,
    operator_verify: Verify,
    client: reqwest::Client,
}

impl std::fmt::Debug for UpdateEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UpdateEngine")
            .field("source", &self.source)
            .field("current_exe", &self.current_exe)
            .field("computer_home", &self.computer_home)
            .field("target_triple", &self.target_triple)
            .field("trust", &self.trust)
            .field(
                "operator_key_configured",
                &self.trust.operator_verifying_key.is_some(),
            )
            .finish()
    }
}

impl UpdateEngine {
    /// Builds the production engine for the Space `config` pairs with.
    ///
    /// # Errors
    ///
    /// Returns an error when the running executable cannot be located or the
    /// HTTP client cannot be built.
    pub fn new(
        source: SpaceSource,
        computer_home: PathBuf,
        trust: TrustPolicy,
    ) -> Result<Self, UpdateError> {
        let raw_exe = std::env::current_exe().map_err(|error| {
            UpdateError::Install(format!("cannot locate the running executable: {error}"))
        })?;
        let current_exe = std::fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
        Self::with(
            source,
            current_exe,
            computer_home,
            env!("NEHA_TARGET_TRIPLE").to_owned(),
            trust,
            Limits::default(),
        )
    }

    /// Builds an engine with every input explicit.
    ///
    /// # Errors
    ///
    /// Returns an error when the HTTP client cannot be built.
    pub fn with(
        source: SpaceSource,
        current_exe: PathBuf,
        computer_home: PathBuf,
        target_triple: String,
        trust: TrustPolicy,
        limits: Limits,
    ) -> Result<Self, UpdateError> {
        let client = source.client()?;
        let verify: Verify = Arc::new(verify_official_manifest);
        let operator_verify: Verify = match trust.operator_verifying_key.clone() {
            None => Arc::clone(&verify),
            Some(Ok(text)) => match verifying_key_from_text(&text) {
                Ok(key) => {
                    Arc::new(move |manifest, signature| verify_manifest(manifest, signature, &key))
                }
                Err(error) => Arc::new(move |_, _| Err(error.clone())),
            },
            Some(Err(error)) => Arc::new(move |_, _| Err(error.clone())),
        };
        Ok(Self {
            source,
            current_exe,
            computer_home,
            target_triple,
            trust,
            limits,
            verify,
            operator_verify,
            client,
        })
    }

    /// The executable an update replaces.
    #[must_use]
    pub fn current_exe(&self) -> &Path {
        &self.current_exe
    }

    /// Verifies releases with the public key `key` (base64url or hex) instead
    /// of the official one.
    #[cfg(test)]
    fn set_test_verifier(&mut self, key: &str) {
        let key = verifying_key_from_text(key).expect("a test verifying key");
        self.verify = std::sync::Arc::new(move |manifest, signature| {
            verify_manifest(manifest, signature, &key)
        });
        // A configured operator key keeps its own trust root. Without one the
        // test verifier stands in for the built-in official fallback.
        if self.trust.operator_verifying_key.is_none() {
            self.operator_verify = std::sync::Arc::clone(&self.verify);
        }
    }

    #[cfg(test)]
    fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Fetches and verifies the manifest envelope at `manifest_path`.
    ///
    /// Nothing is written. `expected_sha256`, when the update pins one, must
    /// equal the digest the signed manifest names for this Computer's artifact.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError::Refused`] for an escaping path, an unsigned or
    /// untrusted release, or a release without an artifact for this platform;
    /// [`UpdateError::Verification`] when the signature or the pin does not
    /// verify; [`UpdateError::Transport`] when the Space cannot be reached.
    pub async fn resolve(
        &self,
        manifest_path: &str,
        expected_sha256: Option<&str>,
    ) -> Result<Resolved, UpdateError> {
        self.resolve_inner(manifest_path, expected_sha256, true)
            .await
    }

    async fn resolve_inner(
        &self,
        manifest_path: &str,
        expected_sha256: Option<&str>,
        require_pin: bool,
    ) -> Result<Resolved, UpdateError> {
        let url = self.source.url(manifest_path)?;
        let deadline = Instant::now()
            .checked_add(self.limits.max_manifest_warmup)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600 * 24));
        let mut attempts = 0_usize;
        let response = loop {
            if attempts > 0 && Instant::now() >= deadline {
                return Err(UpdateError::Transport(
                    "the Space did not finish preparing the release manifest before the deadline"
                        .to_owned(),
                ));
            }
            attempts += 1;
            if attempts > MAX_MANIFEST_ATTEMPTS {
                return Err(UpdateError::Transport(
                    "the Space did not finish preparing the release manifest after too many attempts"
                        .to_owned(),
                ));
            }
            let response = self
                .source
                .get(&self.client, &url, MANIFEST_TIMEOUT)
                .await?;
            match response.status().as_u16() {
                200 => break response,
                202 => {
                    let wait = retry_after(&response, self.limits);
                    if Instant::now() + wait > deadline {
                        return Err(UpdateError::Transport(
                            "the Space is still preparing the release manifest; try again later"
                                .to_owned(),
                        ));
                    }
                    tokio::time::sleep(wait).await;
                }
                status => {
                    return Err(UpdateError::Transport(format!(
                        "the Space answered the manifest request with HTTP {status}"
                    )));
                }
            }
        };
        let status = response.status();
        if !status.is_success() {
            return Err(UpdateError::Transport(format!(
                "the Space answered the manifest request with HTTP {status}"
            )));
        }
        let body = read_bounded(response, MAX_MANIFEST_BYTES)
            .await?
            .ok_or_else(|| {
                UpdateError::Refused("the manifest envelope is larger than 1 MiB".to_owned())
            })?;
        let envelope: UpdateManifestResponse = serde_json::from_slice(&body).map_err(|error| {
            UpdateError::Refused(format!("the manifest envelope is not valid: {error}"))
        })?;
        self.verified(&envelope, expected_sha256, require_pin)
    }

    fn verified(
        &self,
        envelope: &UpdateManifestResponse,
        expected_sha256: Option<&str>,
        require_pin: bool,
    ) -> Result<Resolved, UpdateError> {
        match envelope.source_kind {
            UpdateSourceKind::Official => {
                let signature = envelope.signature.as_deref().ok_or_else(|| {
                    UpdateError::Verification("the release manifest is not signed".to_owned())
                })?;
                (self.verify)(&envelope.manifest, signature).map_err(|error| {
                    UpdateError::Verification(format!(
                        "the release manifest signature does not verify: {error}"
                    ))
                })?;
            }
            UpdateSourceKind::Operator => {
                let signature = envelope.signature.as_deref().ok_or_else(|| {
                    UpdateError::Verification("the release manifest is not signed".to_owned())
                })?;
                (self.operator_verify)(&envelope.manifest, signature).map_err(|error| {
                    UpdateError::Verification(format!(
                        "the operator release manifest signature does not verify with \
                         NEHA_COMPUTER_UPDATE_PUBKEY (or the official fallback): {error}"
                    ))
                })?;
            }
            UpdateSourceKind::SelfBinary => {
                if !self.trust.trust_space_builds {
                    return Err(UpdateError::Refused(
                        "the Space offers its own build, which this machine does not trust; \
                         opt in with NEHA_COMPUTER_TRUST_SPACE_BUILDS=1 or --trust-space-builds"
                            .to_owned(),
                    ));
                }
                if require_pin && expected_sha256.is_none() {
                    return Err(UpdateError::Refused(
                        "a Space build is accepted only when the update pins its digest".to_owned(),
                    ));
                }
            }
        }
        let artifact_key = format!("{}/{}", self.target_triple, ARTIFACT_KIND);
        let artifact = envelope
            .manifest
            .artifacts
            .get(&artifact_key)
            .cloned()
            .ok_or_else(|| {
                UpdateError::Refused(format!(
                    "the release has no {artifact_key} artifact for this Computer"
                ))
            })?;
        if let Some(pin) = expected_sha256
            && !pin.eq_ignore_ascii_case(&artifact.sha256)
        {
            return Err(UpdateError::Verification(
                "the artifact digest differs from the one the update pinned".to_owned(),
            ));
        }
        let download_path = envelope.artifacts.get(&artifact_key).ok_or_else(|| {
            UpdateError::Refused(format!(
                "the manifest names no download path for {artifact_key}"
            ))
        })?;
        let download_url = self.source.url(download_path)?;
        Ok(Resolved {
            source_kind: envelope.source_kind,
            manifest: envelope.manifest.clone(),
            artifact_key,
            artifact,
            download_url,
        })
    }

    /// Reports what an update from this Space would install, without writing
    /// anything.
    ///
    /// # Errors
    ///
    /// Returns every error [`resolve`](Self::resolve) returns.
    pub async fn check(&self, manifest_path: &str) -> Result<CheckReport, UpdateError> {
        // A read-only check may describe an explicitly trusted Space build
        // before the command has a digest to pin. Installing still always
        // requires the request's expected_sha256.
        let resolved = self.resolve_inner(manifest_path, None, false).await?;
        let current_build_id = neha::build_info::build_id().map(str::to_owned).or_else(|| {
            (resolved.source_kind == UpdateSourceKind::SelfBinary
                && resolved.manifest.build_id.starts_with("self-"))
            .then(|| self_binary_build_id(&self.current_exe))
            .flatten()
        });
        let update_needed = neha::computer::classify_computer_build(
            neha::computer::CHANNEL_VERSION,
            Some(neha::build_info::APP_VERSION),
            current_build_id.as_deref(),
            resolved.manifest.channel_version,
            &resolved.manifest.version,
            Some(&resolved.manifest.build_id),
            false,
        )
        .needs_update();
        Ok(CheckReport {
            current_version: neha::build_info::APP_VERSION.to_owned(),
            current_build_id,
            target_version: resolved.manifest.version.clone(),
            target_build_id: resolved.manifest.build_id.clone(),
            source_kind: resolved.source_kind,
            artifact_key: resolved.artifact_key,
            artifact_sha256: resolved.artifact.sha256,
            artifact_size: resolved.artifact.size,
            update_needed,
        })
    }

    /// Downloads, verifies, extracts, and pre-runs the release `request`
    /// names, leaving the verified executable beside the current one.
    ///
    /// `cancelled` ends the update when it resolves; every staged file is
    /// removed. The current executable is never touched.
    ///
    /// # Errors
    ///
    /// Returns every error [`resolve`](Self::resolve) returns, and
    /// [`UpdateError::Verification`] when the downloaded bytes do not match
    /// the manifest, [`UpdateError::Artifact`] for an archive that holds
    /// anything but one plain `neha` executable, and
    /// [`UpdateError::Prerun`] when the new executable does not answer
    /// `--version` in time.
    pub async fn prepare(
        &self,
        request: &UpdateRequest,
        sink: &dyn ProgressSink,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Prepared, UpdateError> {
        let lock = UpdaterLock::acquire(&self.computer_home)?;
        if PendingUpdate::read(&self.computer_home)
            .map_err(|error| {
                UpdateError::Install(format!("cannot read the pending update: {error}"))
            })?
            .is_some()
        {
            return Err(UpdateError::Refused(
                "another update is pending confirmation or rollback; no new update was started"
                    .to_owned(),
            ));
        }
        let mut cancelled = pin!(cancelled);
        let resolved = tokio::select! {
            biased;
            () = &mut cancelled => return Err(UpdateError::Cancelled("the update was stopped".to_owned())),
            resolved = self.resolve(&request.manifest_path, request.expected_sha256.as_deref()) => resolved?,
        };
        if resolved.manifest.version != request.target_version {
            return Err(UpdateError::Refused(
                "the release manifest version differs from the requested update".to_owned(),
            ));
        }
        if request
            .target_build_id
            .as_deref()
            .is_some_and(|expected| expected != resolved.manifest.build_id)
        {
            return Err(UpdateError::Refused(
                "the release manifest build differs from the requested update".to_owned(),
            ));
        }
        if neha::computer::target_is_downgrade(
            Some(resolved.manifest.channel_version),
            &resolved.manifest.version,
            neha::computer::CHANNEL_VERSION,
            neha::build_info::APP_VERSION,
        ) {
            return Err(UpdateError::Refused(
                neha::computer::UPDATE_DOWNGRADE_REFUSAL.to_owned(),
            ));
        }
        let new_exe = new_exe_path(&self.current_exe);
        let download = temporary_download_path(&self.current_exe);
        let sibling_ui_exists = sibling_ui_dir(&self.current_exe).is_dir();
        let ui_staging = sibling_ui_exists.then(|| new_ui_dir(&self.current_exe));
        let mut staged = Prepared {
            resolved,
            new_exe,
            new_ui_dir: ui_staging.clone(),
            download: download.clone(),
            keep: false,
            _lock: Some(lock),
        };
        tokio::select! {
            biased;
            () = &mut cancelled => return Err(UpdateError::Cancelled("the update was stopped".to_owned())),
            downloaded = self.download(&staged.resolved, &download, sink) => downloaded?,
        }
        sink.progress(Progress::stage(UpdateStage::Verifying));
        let mut extract = tokio::task::spawn_blocking({
            let archive = download.clone();
            let destination = staged.new_exe.clone();
            let ui_dest = ui_staging.clone();
            let max = self.limits.max_artifact_bytes;
            move || extract_executable_and_ui(&archive, &destination, ui_dest.as_deref(), max)
        });
        let extracted_ui = tokio::select! {
            biased;
            () = &mut cancelled => {
                // The blocking extraction finishes on its own; the staged
                // files go when `staged` drops on the way out.
                let _ = (&mut extract).await;
                return Err(UpdateError::Cancelled("the update was stopped".to_owned()));
            }
            extracted = &mut extract => extracted.map_err(|error| UpdateError::Install(format!("the extraction task failed: {error}")))??,
        };
        if !extracted_ui && let Some(dir) = staged.new_ui_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        sink.progress(Progress::stage(UpdateStage::Installing));
        self.prerun(&staged.new_exe, &staged.resolved.manifest.version)
            .await?;
        Ok(staged)
    }

    async fn download(
        &self,
        resolved: &Resolved,
        destination: &Path,
        sink: &dyn ProgressSink,
    ) -> Result<(), UpdateError> {
        sink.progress(Progress::stage(UpdateStage::Downloading));
        let deadline = Instant::now()
            .checked_add(self.limits.max_warmup)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600 * 24));
        let response = loop {
            let response = self
                .source
                .get(&self.client, &resolved.download_url, DOWNLOAD_TIMEOUT)
                .await?;
            match response.status().as_u16() {
                // The Space is still caching the artifact: poll as often as
                // it asks, within the warm-up bound.
                202 => {
                    let wait = retry_after(&response, self.limits);
                    if Instant::now() + wait > deadline {
                        return Err(UpdateError::Transport(
                            "the Space is still preparing the release artifact; try again later"
                                .to_owned(),
                        ));
                    }
                    tokio::time::sleep(wait).await;
                }
                200 => break response,
                status => {
                    return Err(UpdateError::Transport(format!(
                        "the Space answered the artifact request with HTTP {status}"
                    )));
                }
            }
        };
        // Anything that fails from here removes the partial download.
        let _cleanup = RemoveOnDrop(destination.to_path_buf());
        let total = response.content_length().filter(|total| *total > 0);
        let mut writer =
            tokio::io::BufWriter::new(tokio::fs::File::create(destination).await.map_err(
                |error| UpdateError::Install(format!("cannot stage the download: {error}")),
            )?);
        let mut hasher = Sha256::new();
        let mut stream = response.bytes_stream();
        let mut written: u64 = 0;
        let mut last_pct: Option<u8> = None;
        if total.is_some() {
            sink.progress(Progress {
                stage: UpdateStage::Downloading,
                progress_pct: Some(0),
                message: None,
            });
        }
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| transport("the download failed", &error))?;
            written = written.saturating_add(chunk.len() as u64);
            if written > self.limits.max_artifact_bytes || written > resolved.artifact.size {
                return Err(UpdateError::Verification(
                    "the artifact is larger than the manifest says or this Computer accepts"
                        .to_owned(),
                ));
            }
            hasher.update(&chunk);
            writer.write_all(&chunk).await.map_err(|error| {
                UpdateError::Install(format!("cannot stage the download: {error}"))
            })?;
            if let Some(total) = total {
                let pct = u8::try_from(written.saturating_mul(100) / total).unwrap_or(100);
                if last_pct != Some(pct) {
                    last_pct = Some(pct);
                    sink.progress(Progress {
                        stage: UpdateStage::Downloading,
                        progress_pct: Some(pct),
                        message: None,
                    });
                }
            }
        }
        writer
            .flush()
            .await
            .map_err(|error| UpdateError::Install(format!("cannot stage the download: {error}")))?;
        drop(writer);
        if written != resolved.artifact.size {
            return Err(UpdateError::Verification(
                "the artifact size differs from its manifest".to_owned(),
            ));
        }
        let digest = hex(&hasher.finalize());
        if !digest.eq_ignore_ascii_case(&resolved.artifact.sha256) {
            return Err(UpdateError::Verification(
                "the artifact digest does not match the signed manifest".to_owned(),
            ));
        }
        std::mem::forget(_cleanup);
        Ok(())
    }

    async fn prerun(&self, new_exe: &Path, expected_version: &str) -> Result<(), UpdateError> {
        let mut command = tokio::process::Command::new(new_exe);
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = command.spawn().map_err(|error| {
            UpdateError::Prerun(format!("the new executable cannot start: {error}"))
        })?;
        match tokio::time::timeout(self.limits.prerun_timeout, child.wait_with_output()).await {
            Ok(Ok(output)) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if prerun_version_matches(&stdout, expected_version) {
                    Ok(())
                } else {
                    Err(UpdateError::Prerun(format!(
                        "the new executable did not report version {expected_version} before it was installed"
                    )))
                }
            }
            Ok(Ok(output)) => Err(UpdateError::Prerun(format!(
                "the new executable exited with {} before it was installed",
                output.status
            ))),
            Ok(Err(error)) => Err(UpdateError::Prerun(format!(
                "the new executable could not be run: {error}"
            ))),
            Err(_) => Err(UpdateError::Prerun(
                "the new executable did not answer --version within the time limit".to_owned(),
            )),
        }
    }

    /// Records the pending update, then swaps the verified executable into
    /// place.
    ///
    /// The record is written first so the executable that starts next finds
    /// it whatever happens. A failed swap clears the record only when the
    /// previous executable is confirmed back at the current path; otherwise
    /// the record and backup remain for recovery.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError::Install`] when the record cannot be written or
    /// the executable cannot be replaced.
    pub fn install(
        &self,
        mut prepared: Prepared,
        request: &UpdateRequest,
    ) -> Result<Installed, UpdateError> {
        let from_sha256 = file_sha256(&self.current_exe)?;
        let to_sha256 = file_sha256(&prepared.new_exe)?;
        let backup = backup_path(&self.current_exe);
        let ui_backup = prepared
            .new_ui_dir
            .is_some()
            .then(|| backup_ui_dir(&self.current_exe));
        let pending = PendingUpdate {
            request_id: request.request_id.clone(),
            space_key: self.source.space_key.clone(),
            from_version: neha::build_info::APP_VERSION.to_owned(),
            to_version: prepared.resolved.manifest.version.clone(),
            target_build_id: Some(prepared.resolved.manifest.build_id.clone()),
            backup_path: backup.clone(),
            ui_backup_path: ui_backup.clone(),
            started_at: None,
            rolled_back: false,
            from_sha256: Some(from_sha256),
            to_sha256: Some(to_sha256),
        };
        pending.write(&self.computer_home).map_err(|error| {
            UpdateError::Install(format!("cannot record the pending update: {error}"))
        })?;
        let new_exe = prepared.new_exe.clone();
        if let Err(failure) = swap_executable(&self.current_exe, &new_exe, &backup) {
            return Err(swap_install_error(&self.computer_home, failure));
        }
        if let (Some(new_ui), Some(ui_backup_path)) = (&prepared.new_ui_dir, &ui_backup) {
            let live_ui = sibling_ui_dir(&self.current_exe);
            if let Err(ui_failure) = swap_ui_directory(&live_ui, new_ui, ui_backup_path) {
                let exe_restored = restore_executable(&self.current_exe, &backup).is_ok();
                let failure = if ui_failure.current_restored && exe_restored {
                    SwapFailure {
                        message: ui_failure.message,
                        current_restored: true,
                    }
                } else {
                    SwapFailure::uncertain(format!(
                        "{}; the previous installation could not be fully restored",
                        ui_failure.message
                    ))
                };
                return Err(swap_install_error(&self.computer_home, failure));
            }
        }
        let _ = std::fs::remove_file(&prepared.download);
        prepared.keep = true;
        let lock = prepared
            ._lock
            .take()
            .expect("a prepared update holds its updater lock");
        Ok(Installed {
            backup_path: backup,
            pending,
            _lock: lock,
        })
    }

    /// Puts the previous executable back after an installed update could not
    /// be started, and removes the record: this process is still the previous
    /// executable, so the update is an ordinary failure, not a rollback.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError::Install`] when the previous executable cannot be
    /// restored; the record stays in that case so the next start sees it.
    pub fn undo(&self, installed: &Installed) -> Result<(), UpdateError> {
        restore_executable(&self.current_exe, &installed.backup_path).map_err(|error| {
            UpdateError::Install(format!(
                "the previous executable {} could not be restored: {error}",
                installed.backup_path.display()
            ))
        })?;
        if let Some(ui_backup) = &installed.pending.ui_backup_path {
            restore_ui_directory(&sibling_ui_dir(&self.current_exe), ui_backup).map_err(
                |error| {
                    UpdateError::Install(format!(
                        "the previous ui directory {} could not be restored: {error}",
                        ui_backup.display()
                    ))
                },
            )?;
        }
        super::update_pending::clear(&self.computer_home);
        Ok(())
    }
}

/// Removes a path when dropped, for a download that failed half way.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn retry_after(response: &reqwest::Response, limits: Limits) -> Duration {
    let seconds = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let wait = Duration::from_secs(seconds.unwrap_or(0));
    if wait.is_zero() {
        limits.retry_after_default
    } else {
        wait.min(limits.max_retry_after)
    }
}

/// Reads a body up to `max` bytes; `None` when it is larger.
async fn read_bounded(
    response: reqwest::Response,
    max: usize,
) -> Result<Option<Vec<u8>>, UpdateError> {
    if response
        .content_length()
        .is_some_and(|length| length > max as u64)
    {
        return Ok(None);
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| transport("the manifest download failed", &error))?;
        if body.len() + chunk.len() > max {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn file_sha256(path: &Path) -> Result<String, UpdateError> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        UpdateError::Install(format!(
            "cannot read the executable before updating: {error}"
        ))
    })?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer).map_err(|error| {
            UpdateError::Install(format!(
                "cannot hash the executable before updating: {error}"
            ))
        })?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex(&hash.finalize()))
}

/// The staged executable's path beside `exe`: `neha.new` or `neha.new.exe`.
#[must_use]
pub fn new_exe_path(exe: &Path) -> PathBuf {
    staged_path(exe, "new")
}

/// The previous executable's path beside `exe`: `neha.prev` on Unix,
/// `neha.exe.old` on Windows.
#[must_use]
pub fn backup_path(exe: &Path) -> PathBuf {
    if cfg!(windows) {
        staged_path(exe, "old")
    } else {
        staged_path(exe, "prev")
    }
}

/// Inserts `tag` between the executable's file stem and its extension.
fn staged_path(exe: &Path, tag: &str) -> PathBuf {
    let file_name = exe.file_name().map_or_else(
        || std::ffi::OsString::from("neha"),
        std::ffi::OsStr::to_os_string,
    );
    let path = Path::new(&file_name);
    let stem = path.file_stem().unwrap_or(path.as_os_str());
    let mut name = std::ffi::OsString::from(stem);
    name.push(".");
    name.push(tag);
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    exe.parent().unwrap_or_else(|| Path::new(".")).join(name)
}

fn temporary_download_path(exe: &Path) -> PathBuf {
    let directory = exe.parent().unwrap_or_else(|| Path::new("."));
    directory.join(format!(".neha-update-{}.tmp", rand::random::<u64>()))
}

/// A failed executable swap and whether the current path is known to hold the
/// previous executable again. When it is not, the pending record and backup are
/// the only recovery state and must survive.
#[derive(Debug)]
struct SwapFailure {
    message: String,
    current_restored: bool,
}

impl SwapFailure {
    fn restored(error: std::io::Error) -> Self {
        Self {
            message: error.to_string(),
            current_restored: true,
        }
    }

    #[allow(dead_code)]
    fn uncertain(message: String) -> Self {
        Self {
            message,
            current_restored: false,
        }
    }
}

fn swap_install_error(computer_home: &Path, failure: SwapFailure) -> UpdateError {
    if failure.current_restored {
        super::update_pending::clear(computer_home);
    }
    UpdateError::Install(format!(
        "the new executable could not be put in place: {}",
        failure.message
    ))
}

/// Verifies that `neha --version` stdout names `expected_version` (supporting
/// clap's `neha <version>` output and bare `<version>`).
fn prerun_version_matches(stdout: &str, expected_version: &str) -> bool {
    let reported = stdout.trim();
    if reported.is_empty() {
        return false;
    }
    let version_token = reported.strip_prefix("neha ").unwrap_or(reported);
    version_token == expected_version
        || version_token
            .strip_prefix(expected_version)
            .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('+'))
}

fn sibling_ui_dir(exe: &Path) -> PathBuf {
    exe.parent().unwrap_or_else(|| Path::new(".")).join("ui")
}

fn new_ui_dir(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("ui.new")
}

fn backup_ui_dir(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("ui.prev")
}

fn swap_ui_directory(live_ui: &Path, new_ui: &Path, backup_ui: &Path) -> Result<(), SwapFailure> {
    if backup_ui.exists()
        && let Err(error) = std::fs::remove_dir_all(backup_ui)
    {
        return Err(SwapFailure::restored(error));
    }
    let moved_live = if live_ui.exists() {
        std::fs::rename(live_ui, backup_ui).map_err(SwapFailure::restored)?;
        true
    } else {
        false
    };
    if let Err(error) = std::fs::rename(new_ui, live_ui) {
        if moved_live {
            return match std::fs::rename(backup_ui, live_ui) {
                Ok(()) => Err(SwapFailure::restored(error)),
                Err(restore_error) => Err(SwapFailure::uncertain(format!(
                    "{error}; the previous ui directory could not be restored either: {restore_error}"
                ))),
            };
        }
        return Err(SwapFailure::restored(error));
    }
    Ok(())
}

fn restore_ui_directory(live_ui: &Path, backup_ui: &Path) -> std::io::Result<()> {
    if !backup_ui.is_dir() {
        return Ok(());
    }
    let failed_ui = live_ui
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("ui.failed");
    let _ = std::fs::remove_dir_all(&failed_ui);
    let moved_live = if live_ui.exists() {
        std::fs::rename(live_ui, &failed_ui)?;
        true
    } else {
        false
    };
    if let Err(error) = std::fs::rename(backup_ui, live_ui) {
        if moved_live {
            let _ = std::fs::rename(&failed_ui, live_ui);
        }
        return Err(error);
    }
    let _ = std::fs::remove_dir_all(&failed_ui);
    Ok(())
}

/// Copies `current` to a sibling temporary file (preserving permissions) and
/// renames it to `backup` when hard-linking is disallowed or unsupported.
#[cfg(unix)]
fn copy_to_backup(current: &Path, backup: &Path) -> std::io::Result<()> {
    let parent = backup.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".neha-backup-{}-{}.tmp",
        std::process::id(),
        rand::random::<u64>()
    ));
    let copy_result = (|| -> std::io::Result<()> {
        let permissions = std::fs::metadata(current)?.permissions();
        std::fs::copy(current, &temp)?;
        std::fs::set_permissions(&temp, permissions)?;
        let file = std::fs::File::open(&temp)?;
        let _ = file.sync_all();
        drop(file);
        std::fs::rename(&temp, backup)
    })();
    if copy_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    copy_result
}

#[cfg(unix)]
fn hard_link_needs_copy_fallback(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::Unsupported
            | std::io::ErrorKind::CrossesDevices
    ) || matches!(
        error.raw_os_error(),
        Some(libc::EPERM | libc::EOPNOTSUPP | libc::EXDEV)
    )
}

/// Moves the current executable aside to `backup` and puts `new` in its
/// place, restoring the previous one when the second move fails.
fn swap_executable(current: &Path, new: &Path, backup: &Path) -> Result<(), SwapFailure> {
    #[cfg(unix)]
    {
        // Keep the old inode reachable through a hard link (falling back to a
        // sibling copy when protected_hardlinks or the filesystem refuses
        // hard_link), then replace the running path with one atomic rename.
        // The current executable is never absent, even for the instant between
        // the two operations.
        match std::fs::remove_file(backup) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(SwapFailure::restored(error)),
        }
        match std::fs::hard_link(current, backup) {
            Ok(()) => {}
            Err(error) if hard_link_needs_copy_fallback(&error) => {
                copy_to_backup(current, backup).map_err(SwapFailure::restored)?;
            }
            Err(error) => return Err(SwapFailure::restored(error)),
        }
        if let Err(error) = std::fs::rename(new, current) {
            let _ = std::fs::remove_file(backup);
            return Err(SwapFailure::restored(error));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // Windows can rename a running executable but cannot hard-link it.
        // A previous update's backup is replaced; a previous update's staged
        // executable was already verified anew.
        let _ = std::fs::remove_file(backup);
        std::fs::rename(current, backup).map_err(SwapFailure::restored)?;
        if let Err(error) = std::fs::rename(new, current) {
            let restored = std::fs::rename(backup, current);
            return match restored {
                Ok(()) => Err(SwapFailure::restored(error)),
                Err(restore_error) => Err(SwapFailure::uncertain(format!(
                    "{error}; the previous executable could not be restored either: {restore_error}"
                ))),
            };
        }
        Ok(())
    }
}

/// Puts `backup` back as the current executable.
fn restore_executable(current: &Path, backup: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        // A running executable can be renamed but not replaced; move the new
        // one aside first and forget it.
        let failed = staged_path(current, "failed");
        let _ = std::fs::remove_file(&failed);
        std::fs::rename(current, &failed)?;
        if let Err(error) = std::fs::rename(backup, current) {
            let _ = std::fs::rename(&failed, current);
            return Err(error);
        }
        let _ = std::fs::remove_file(&failed);
        return Ok(());
    }
    std::fs::rename(backup, current)
}

/// Restores the disposition a failed `exec` leaves behind.
///
/// `exec` resets every signal to its default before it tries the new image,
/// and when the image cannot start this process keeps running with SIGPIPE
/// at its default. Rust starts every program with SIGPIPE ignored so a write
/// to a closed socket is an error instead of a silent death; the daemon must
/// keep that after a restart it survived.
#[cfg(unix)]
#[allow(unsafe_code)]
fn keep_ignoring_sigpipe() {
    // SAFETY: `signal` changes only this process's SIGPIPE disposition.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

/// Replaces this process with the executable at `exe`, keeping its arguments.
///
/// On Unix the call is `execve`: the same process keeps its process id, so a
/// `systemd` `Type=simple` service never sees it stop, and every long-lived
/// child of the daemon keeps its parent. On Windows a new detached process is
/// started with the same arguments and this one exits.
///
/// The only way this returns is a failed `exec`. That failure also leaves the
/// process's signal handling as the new image would have started with it —
/// every disposition reset — so a caller that could not restart must not keep
/// serving in this process; it reports the failure and ends, letting the
/// service manager start the previous executable again.
pub fn exec_into_current(exe: &Path) -> UpdateError {
    let mut command = std::process::Command::new(exe);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // `exec` only returns when it failed, in which case the previous
        // image keeps running and hears why.
        let error = command.exec();
        keep_ignoring_sigpipe();
        UpdateError::Install(format!(
            "restarting into the new executable failed: {error}"
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        match command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
        {
            Ok(_) => std::process::exit(0),
            Err(error) => {
                UpdateError::Install(format!("starting the new executable failed: {error}"))
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = command;
        UpdateError::Install("this platform cannot restart into a new executable".to_owned())
    }
}

/// Ends a restart that could not happen: the process must not keep serving
/// with the signal state a failed `exec` leaves, so it reports why and exits
/// for the service manager to start the previous executable again.
pub fn restart_failed(message: &str) -> ! {
    tracing::error!(
        target: "neha::computer",
        event = "computer.update.restart_failed",
        error_message = neha::diagnostics::scrub_error(message).as_str(),
        "ending this process so the previous executable can be started again"
    );
    std::process::exit(1)
}

/// Restores the previous executable and restarts into it.
///
/// The previous executable is put back first and the record is marked rolled
/// back only when that worked, so a restore that fails leaves the record as it
/// was for the next start to try again. Never returns when the restart works.
/// A restart the kernel refuses ends this process (see [`exec_into_current`]).
///
/// # Errors
///
/// Returns [`UpdateError::Install`] when the previous executable cannot be
/// restored or the record cannot be written. If only the record write failed,
/// the next start recognizes the restored executable by its recorded digest
/// and reports RolledBack instead of treating it as the new binary.
pub fn rollback_and_restart(
    computer_home: &Path,
    pending: &mut PendingUpdate,
    current_exe: &Path,
) -> Result<std::convert::Infallible, UpdateError> {
    restore_executable(current_exe, &pending.backup_path).map_err(|error| {
        UpdateError::Install(format!(
            "the previous executable {} could not be restored: {error}",
            pending.backup_path.display()
        ))
    })?;
    if let Some(ui_backup) = &pending.ui_backup_path
        && let Err(error) = restore_ui_directory(&sibling_ui_dir(current_exe), ui_backup)
    {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.update.rollback_ui_failed",
            error = %error,
            "the previous sibling ui bundle could not be restored during rollback"
        );
    }
    pending
        .mark_rolled_back(computer_home)
        .map_err(|error| UpdateError::Install(format!("cannot record the rollback: {error}")))?;
    let failure = exec_into_current(current_exe);
    restart_failed(&failure.to_string())
}

/// Clears a confirmed update: the record, the backup executable, and any
/// backup sibling `ui/` directory go.
pub fn confirm(computer_home: &Path, pending: &PendingUpdate) {
    super::update_pending::clear(computer_home);
    let _ = std::fs::remove_file(&pending.backup_path);
    if let Some(ui_backup) = &pending.ui_backup_path {
        let _ = std::fs::remove_dir_all(ui_backup);
    }
}

/// Maximum tar entries an update archive may hold before it is rejected as a
/// tar bomb.
const MAX_ARCHIVE_ENTRIES: usize = 10_000;

/// Modest headroom above `max` for tar headers, padding, and EOF blocks.
const MAX_TAR_HEADER_OVERHEAD: u64 = 16 * 1024 * 1024;
const MIN_TAR_HEADER_OVERHEAD: u64 = 64 * 1024;

/// A bounded `Read` adapter that stops gzip decompression as soon as total
/// decompressed bytes exceed `remaining`, defeating PAX/LongName/zero-byte tar
/// bombs before tar header allocation can run away.
struct BoundedReader<R> {
    inner: R,
    remaining: u64,
    exceeded: bool,
}

impl<R> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded: false,
        }
    }
}

impl<R: std::io::Read> std::io::Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.exceeded {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the archive holds more decompressed bytes than the artifact limit",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let cap = usize::try_from(self.remaining.saturating_add(1))
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let read = self.inner.read(&mut buf[..cap])?;
        if (read as u64) > self.remaining {
            self.remaining = 0;
            self.exceeded = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the archive holds more decompressed bytes than the artifact limit",
            ));
        }
        self.remaining -= read as u64;
        Ok(read)
    }
}

/// Extracts the single `neha` executable an archive holds into `dest`,
/// ignoring sibling `ui/` assets.
#[cfg(test)]
fn extract_executable(archive: &Path, dest: &Path, max: u64) -> Result<(), UpdateError> {
    extract_executable_and_ui(archive, dest, None, max).map(|_| ())
}

/// Extracts the single `neha` executable an archive holds into `dest`, and
/// optionally extracts the sibling `ui/` bundle into `ui_dest` when provided.
///
/// Official CLI release archives wrap `neha` (or `neha.exe`) and a sibling
/// `ui/` bundle in one top-level directory (`neha-{version}-{target}/`). Safe
/// relative regular files inside that sibling `ui/` tree are extracted when
/// `ui_dest` is `Some` and ignored otherwise. Every other entry is refused: a
/// second executable, any other regular file outside `ui/`, a symbolic or hard
/// link, or a path that escapes the archive. The decompressed stream and total
/// entry count are bounded so tar/gzip bombs fail immediately.
fn extract_executable_and_ui(
    archive: &Path,
    dest: &Path,
    ui_dest: Option<&Path>,
    max: u64,
) -> Result<bool, UpdateError> {
    let artifact = |message: String| UpdateError::Artifact(message);
    if let Some(ui_dir) = ui_dest
        && ui_dir.exists()
    {
        std::fs::remove_dir_all(ui_dir).map_err(|error| {
            UpdateError::Install(format!("cannot prepare the ui staging directory: {error}"))
        })?;
    }
    let result = extract_executable_and_ui_inner(archive, dest, ui_dest, max, artifact);
    if result.is_err()
        && let Some(ui_dir) = ui_dest
    {
        let _ = std::fs::remove_dir_all(ui_dir);
    }
    result
}

fn extract_executable_and_ui_inner(
    archive: &Path,
    dest: &Path,
    ui_dest: Option<&Path>,
    max: u64,
    artifact: impl Fn(String) -> UpdateError,
) -> Result<bool, UpdateError> {
    let file = std::fs::File::open(archive)
        .map_err(|error| artifact(format!("the archive cannot be read: {error}")))?;
    let overhead = max.clamp(MIN_TAR_HEADER_OVERHEAD, MAX_TAR_HEADER_OVERHEAD);
    let stream_limit = max.saturating_add(overhead);
    let mut tar = tar::Archive::new(BoundedReader::new(GzDecoder::new(file), stream_limit));
    let mut found = false;
    let mut extracted_ui = false;
    let mut remaining = max;
    let mut entry_count = 0_usize;
    let entries = tar
        .entries()
        .map_err(|error| artifact(format!("the archive cannot be read: {error}")))?;
    for entry in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(artifact(format!(
                "the archive holds more than {MAX_ARCHIVE_ENTRIES} entries"
            )));
        }
        let mut entry =
            entry.map_err(|error| artifact(format!("the archive cannot be read: {error}")))?;
        let path = entry
            .path()
            .map_err(|error| artifact(format!("an archive entry has no usable path: {error}")))?
            .into_owned();
        let parts = match archive_components(&path) {
            Some(parts) => parts,
            None => {
                return Err(artifact(format!(
                    "the archive holds {}, which is an unsafe path",
                    path.display()
                )));
            }
        };
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let name = parts.last().map(String::as_str).unwrap_or("");
        if !kind.is_file() {
            return Err(artifact(format!(
                "the archive entry {name} is not a regular file"
            )));
        }
        if let Some(relative_ui) = bundled_ui_relative_path(&parts) {
            if let Some(ui_root) = ui_dest {
                let target = ui_root.join(relative_ui);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        UpdateError::Install(format!(
                            "cannot create the ui staging directory: {error}"
                        ))
                    })?;
                }
                let mut output =
                    std::io::BufWriter::new(std::fs::File::create(&target).map_err(|error| {
                        UpdateError::Install(format!("cannot stage a ui asset: {error}"))
                    })?);
                let mut buffer = [0_u8; 64 * 1024];
                loop {
                    let read = entry.read(&mut buffer).map_err(|error| {
                        artifact(format!("a ui asset cannot be extracted: {error}"))
                    })?;
                    if read == 0 {
                        break;
                    }
                    let Some(left) = remaining.checked_sub(read as u64) else {
                        return Err(artifact(
                            "the archive holds more decompressed bytes than the artifact limit"
                                .to_owned(),
                        ));
                    };
                    remaining = left;
                    output.write_all(&buffer[..read]).map_err(|error| {
                        UpdateError::Install(format!("cannot stage a ui asset: {error}"))
                    })?;
                }
                output.flush().map_err(|error| {
                    UpdateError::Install(format!("cannot stage a ui asset: {error}"))
                })?;
                extracted_ui = true;
            } else {
                // Bound total decompressed bytes even for skipped `ui/` assets so
                // a compressed zero-filled entry cannot bypass the artifact limit.
                let Some(left) = remaining.checked_sub(entry.size()) else {
                    return Err(artifact(
                        "the archive holds more decompressed bytes than the artifact limit"
                            .to_owned(),
                    ));
                };
                remaining = left;
            }
            continue;
        }
        if !is_root_executable(&parts) {
            return Err(artifact(format!(
                "the archive holds {name}; only the neha executable may be installed"
            )));
        }
        if found {
            return Err(artifact(
                "the archive holds more than one executable".to_owned(),
            ));
        }
        found = true;
        let mut output = std::io::BufWriter::new(std::fs::File::create(dest).map_err(|error| {
            UpdateError::Install(format!("cannot stage the executable: {error}"))
        })?);
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = entry.read(&mut buffer).map_err(|error| {
                artifact(format!("the executable cannot be extracted: {error}"))
            })?;
            if read == 0 {
                break;
            }
            let Some(left) = remaining.checked_sub(read as u64) else {
                return Err(artifact(
                    "the executable inside the archive is larger than the artifact limit"
                        .to_owned(),
                ));
            };
            remaining = left;
            output.write_all(&buffer[..read]).map_err(|error| {
                UpdateError::Install(format!("cannot stage the executable: {error}"))
            })?;
        }
        output.flush().map_err(|error| {
            UpdateError::Install(format!("cannot stage the executable: {error}"))
        })?;
        drop(output);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755)).map_err(
                |error| {
                    UpdateError::Install(format!("cannot make the executable runnable: {error}"))
                },
            )?;
        }
        #[cfg(not(unix))]
        let _ = dest;
    }
    if found {
        Ok(extracted_ui)
    } else {
        Err(artifact("the archive holds no executable".to_owned()))
    }
}

/// Normal components of a safe relative archive path.
///
/// Returns `None` for an absolute path, a parent reference, a Windows prefix,
/// or an empty path, so an archive entry can never address a file outside its
/// own tree.
fn archive_components(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return None;
            }
        }
    }
    (!parts.is_empty()).then_some(parts)
}

/// Whether `parts` names `neha` or `neha.exe` at archive root or one wrapper
/// directory deep.
fn is_root_executable(parts: &[String]) -> bool {
    matches!(
        parts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["neha" | "neha.exe"] | [_, "neha" | "neha.exe"]
    )
}

/// Returns the relative path inside `ui/` when `parts` names a regular asset
/// inside the release tarball's sibling `ui/` bundle (`ui/...` or
/// `<top-dir>/ui/...`).
fn bundled_ui_relative_path(parts: &[String]) -> Option<PathBuf> {
    let tail = if parts.len() >= 2 && parts[0] == "ui" {
        &parts[1..]
    } else if parts.len() >= 3 && parts[1] == "ui" {
        &parts[2..]
    } else {
        return None;
    };
    let mut relative = PathBuf::new();
    for segment in tail {
        relative.push(segment);
    }
    Some(relative)
}

/// Derives the content-based build identifier (`self-<12 hex>`) for an
/// untagged dev executable so `neha update --check --trust-space-builds`
/// compares against a Space's `self_binary` build accurately.
fn self_binary_build_id(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let hex = hasher
        .finalize()
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Some(format!("self-{hex}"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha_crypto::release_manifest::{
        ReleaseArtifact, ReleaseManifest, UpdateManifestResponse, UpdateSourceKind, sign_manifest,
        signing_key_from_text,
    };
    use sha2::{Digest as _, Sha256};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::{
        CheckReport, IDLE_TIMEOUT, Limits, MAX_ARTIFACT_BYTES, Progress, ProgressSink, SpaceSource,
        TrustPolicy, UpdateEngine, UpdateError, UpdateRequest, UpdaterLock, backup_path,
        exec_into_current, extract_executable, is_same_origin_relative, new_exe_path,
        rollback_and_restart, swap_install_error,
    };
    use crate::daemon::update_pending::PendingUpdate;

    const TARGET: &str = "x86_64-unknown-linux-gnu";
    const SEED: [u8; 32] = [7_u8; 32];
    const SCRIPT: &[u8] = b"#!/bin/sh\necho neha 2027.1.1\n";

    /// A sink that records every report.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Progress>>);

    impl ProgressSink for Recorder {
        fn progress(&self, progress: Progress) {
            self.0.lock().unwrap().push(progress);
        }
    }

    impl Recorder {
        /// The stages reported, with a stage repeated in a row named once.
        fn stages(&self) -> Vec<neha::computer::UpdateStage> {
            let mut stages: Vec<neha::computer::UpdateStage> = Vec::new();
            for stage in self.0.lock().unwrap().iter().map(|p| p.stage) {
                if stages.last() != Some(&stage) {
                    stages.push(stage);
                }
            }
            stages
        }
    }

    fn sha256(bytes: &[u8]) -> String {
        super::hex(&Sha256::digest(bytes))
    }

    /// One raw 512-byte tar header followed by `data` and its padding.
    fn tar_entry(name: &str, typeflag: u8, link: &str, data: &[u8], mode: u32) -> Vec<u8> {
        fn octal(slot: &mut [u8], value: u64) {
            let text = format!("{value:0width$o}", width = slot.len() - 1);
            slot[..text.len()].copy_from_slice(text.as_bytes());
        }
        let mut header = [0_u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut header[100..108], u64::from(mode));
        octal(&mut header[108..116], 0);
        octal(&mut header[116..124], 0);
        octal(&mut header[124..136], data.len() as u64);
        octal(&mut header[136..148], 0);
        header[156] = typeflag;
        header[157..157 + link.len()].copy_from_slice(link.as_bytes());
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        for byte in &mut header[148..156] {
            *byte = b' ';
        }
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut entry = header.to_vec();
        entry.extend_from_slice(data);
        entry.extend(std::iter::repeat_n(0_u8, (512 - data.len() % 512) % 512));
        entry
    }

    const REGULAR: u8 = b'0';
    const SYMLINK: u8 = b'2';
    const DIRECTORY: u8 = b'5';

    fn tar_gz(entries: &[Vec<u8>]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        for entry in entries {
            gzip.write_all(entry).unwrap();
        }
        gzip.write_all(&[0_u8; 1024]).unwrap();
        gzip.finish().unwrap()
    }

    fn good_archive() -> Vec<u8> {
        tar_gz(&[tar_entry("neha", REGULAR, "", SCRIPT, 0o755)])
    }

    #[derive(Clone)]
    struct Release {
        manifest: ReleaseManifest,
        envelope: UpdateManifestResponse,
        archive: Vec<u8>,
    }

    fn release(kind: UpdateSourceKind, signed: bool) -> Release {
        let archive = good_archive();
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            format!("{TARGET}/cli"),
            ReleaseArtifact {
                filename: "neha-2027.1.1.tar.gz".to_owned(),
                sha256: sha256(&archive),
                size: archive.len() as u64,
            },
        );
        let manifest = ReleaseManifest {
            version: "2027.1.1".to_owned(),
            build_id: "def456".to_owned(),
            channel_version: neha::computer::CHANNEL_VERSION,
            min_channel_version: neha::computer::MIN_CHANNEL_VERSION,
            published_at: "2026-12-22T09:00:00Z".to_owned(),
            artifacts,
        };
        let signature = signed.then(|| {
            sign_manifest(&manifest, &signing_key_from_text(&hex_seed()).unwrap()).unwrap()
        });
        let mut downloads = BTreeMap::new();
        downloads.insert(
            format!("{TARGET}/cli"),
            format!("/api/computer/update/artifact/{TARGET}/cli"),
        );
        Release {
            envelope: UpdateManifestResponse {
                source_kind: kind,
                manifest: manifest.clone(),
                signature,
                artifacts: downloads,
            },
            manifest,
            archive,
        }
    }

    fn hex_seed() -> String {
        SEED.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn public_key() -> String {
        URL_SAFE_NO_PAD.encode(
            signing_key_from_text(&hex_seed())
                .unwrap()
                .verifying_key()
                .to_bytes(),
        )
    }

    /// What the mock Space saw.
    #[derive(Default)]
    struct Seen {
        manifest_requests: AtomicUsize,
        artifact_requests: AtomicUsize,
        authorizations: Mutex<Vec<String>>,
    }

    /// A mock Space serving the manifest envelope and an artifact that answers
    /// `202` with `Retry-After: 1` for the first `warmup` requests.
    async fn mock_space(
        release: Arc<Release>,
        warmup: usize,
        artifact_override: Option<(u16, Vec<u8>)>,
    ) -> (String, Arc<Seen>) {
        mock_space_with_manifest_warmup(release, warmup, 0, artifact_override).await
    }

    async fn mock_space_with_manifest_warmup(
        release: Arc<Release>,
        warmup: usize,
        manifest_warmup: usize,
        artifact_override: Option<(u16, Vec<u8>)>,
    ) -> (String, Arc<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Seen::default());
        let server_seen = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let release = Arc::clone(&release);
                let seen = Arc::clone(&server_seen);
                let artifact_override = artifact_override.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(read) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        request.extend_from_slice(&chunk[..read]);
                    }
                    let text = String::from_utf8_lossy(&request);
                    let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    if let Some((_, value)) = text.lines().find_map(|line| {
                        line.split_once(':')
                            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    }) {
                        seen.authorizations
                            .lock()
                            .unwrap()
                            .push(value.trim().to_owned());
                    }
                    let (status, headers, body) = if path.ends_with("/manifest") {
                        let nth = seen.manifest_requests.fetch_add(1, Ordering::SeqCst);
                        if nth < manifest_warmup {
                            (
                                "202 Accepted".to_owned(),
                                "retry-after: 1\r\n".to_owned(),
                                Vec::new(),
                            )
                        } else {
                            let body = serde_json::to_vec(&release.envelope).unwrap();
                            (
                                "200 OK".to_owned(),
                                "content-type: application/json\r\n".to_owned(),
                                body,
                            )
                        }
                    } else {
                        let nth = seen.artifact_requests.fetch_add(1, Ordering::SeqCst);
                        match &artifact_override {
                            Some((status, body)) => {
                                (format!("{status} Status"), String::new(), body.clone())
                            }
                            None if nth < warmup => (
                                "202 Accepted".to_owned(),
                                "retry-after: 1\r\n".to_owned(),
                                Vec::new(),
                            ),
                            None => (
                                "200 OK".to_owned(),
                                "content-type: application/octet-stream\r\n".to_owned(),
                                release.archive.clone(),
                            ),
                        }
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    );
                    assert!(
                        headers.is_empty() || headers.ends_with("\r\n"),
                        "each header ends its line"
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{address}"), seen)
    }

    fn source(space_url: String) -> SpaceSource {
        SpaceSource {
            space_url,
            space_key: "http://127.0.0.1:7337".to_owned(),
            token: "machine-token".to_owned(),
            bridge_cookie: None,
        }
    }

    fn test_engine(space: &SpaceSource, home: &Path, trust: TrustPolicy) -> UpdateEngine {
        let mut engine = UpdateEngine::with(
            space.clone(),
            home.join("bin").join("neha"),
            home.join("home").to_path_buf(),
            TARGET.to_owned(),
            trust,
            Limits::default(),
        )
        .unwrap();
        engine.set_test_verifier(&public_key());
        engine
    }

    /// A `neha` shell script standing in for the running executable.
    fn fake_neha(home: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("home")).unwrap();
        let exe = home.join("bin").join("neha");
        std::fs::write(&exe, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        exe
    }

    fn request(release: &Release, pin: bool) -> UpdateRequest {
        UpdateRequest::new(
            "update-1".to_owned(),
            "2027.1.1".to_owned(),
            Some("def456".to_owned()),
            "/api/computer/update/manifest".to_owned(),
            pin.then(|| {
                release.manifest.artifacts[&format!("{TARGET}/cli")]
                    .sha256
                    .clone()
            }),
        )
        .unwrap()
    }

    fn never() -> std::future::Pending<()> {
        std::future::pending()
    }

    #[test]
    fn a_request_refuses_an_escaping_manifest_path_or_a_malformed_pin() {
        assert!(is_same_origin_relative("/api/computer/update/manifest"));
        for escaping in [
            "https://evil.example/manifest.json",
            "//evil.example/manifest.json",
            "/api/../secret",
            "manifest.json",
            "/api\\manifest",
            "/api/mani fest",
        ] {
            assert!(!is_same_origin_relative(escaping), "{escaping:?}");
            assert!(matches!(
                UpdateRequest::new(
                    "u".to_owned(),
                    "1".to_owned(),
                    None,
                    escaping.to_owned(),
                    None
                ),
                Err(UpdateError::Refused(_))
            ));
        }
        assert!(matches!(
            UpdateRequest::new(
                "u".to_owned(),
                "1".to_owned(),
                None,
                "/api/computer/update/manifest".to_owned(),
                Some("AB".repeat(32))
            ),
            Err(UpdateError::Refused(_))
        ));
        assert!(matches!(
            UpdateRequest::new(" ".to_owned(), "1".to_owned(), None, "/m".to_owned(), None),
            Err(UpdateError::Refused(_))
        ));
        // A path with a query or a harmless `.` segment is still same-origin.
        assert!(is_same_origin_relative(
            "/api/computer/update/manifest?target=x"
        ));
        assert!(is_same_origin_relative("/api/./manifest"));
    }

    #[test]
    fn staged_paths_sit_beside_the_executable() {
        assert_eq!(
            new_exe_path(Path::new("/opt/neha/neha")),
            Path::new("/opt/neha/neha.new")
        );
        assert_eq!(
            backup_path(Path::new("/opt/neha/neha")),
            Path::new("/opt/neha/neha.prev")
        );
        assert_eq!(
            new_exe_path(Path::new(r"C:\Neha\neha.exe")),
            Path::new(r"C:\Neha\neha.new.exe")
        );
    }

    #[cfg(unix)]
    fn assert_is_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[cfg(unix)]
    #[test]
    fn extraction_accepts_one_plain_executable_and_refuses_everything_else() {
        let home = tempfile::tempdir().unwrap();
        let dest = home.path().join("neha.new");
        let archive = home.path().join("a.tar.gz");
        for good in [
            good_archive(),
            // A leading `./` is the same plain name, and `neha.exe` is the
            // Windows spelling of the same single executable.
            tar_gz(&[tar_entry("./neha", REGULAR, "", SCRIPT, 0o644)]),
            tar_gz(&[tar_entry("neha.exe", REGULAR, "", SCRIPT, 0o755)]),
            // Release archives wrap the executable in a version directory.
            tar_gz(&[
                tar_entry(
                    "neha-2026.12.1-x86_64-unknown-linux-gnu",
                    DIRECTORY,
                    "",
                    b"",
                    0o755,
                ),
                tar_entry(
                    "neha-2026.12.1-x86_64-unknown-linux-gnu/neha",
                    REGULAR,
                    "",
                    SCRIPT,
                    0o755,
                ),
            ]),
            tar_gz(&[tar_entry(
                "neha-2026.12.1-x86_64-unknown-linux-gnu/neha",
                REGULAR,
                "",
                SCRIPT,
                0o755,
            )]),
            tar_gz(&[tar_entry("bin/neha.exe", REGULAR, "", SCRIPT, 0o755)]),
        ] {
            std::fs::write(&archive, good).unwrap();
            extract_executable(&archive, &dest, MAX_ARTIFACT_BYTES).unwrap();
            assert_eq!(std::fs::read(&dest).unwrap(), SCRIPT);
            assert_is_executable(&dest);
        }
        for (bad, reason) in [
            (
                tar_gz(&[
                    tar_entry("neha", REGULAR, "", SCRIPT, 0o755),
                    tar_entry("neha", REGULAR, "", SCRIPT, 0o755),
                ]),
                "more than one",
            ),
            (
                tar_gz(&[tar_entry("README.md", REGULAR, "", b"x", 0o644)]),
                "only the neha",
            ),
            (
                tar_gz(&[tar_entry("neha", SYMLINK, "/bin/sh", b"", 0o755)]),
                "not a regular file",
            ),
            (
                tar_gz(&[tar_entry("neha-dir", DIRECTORY, "", b"", 0o755)]),
                "holds no executable",
            ),
            (
                tar_gz(&[tar_entry("../neha", REGULAR, "", SCRIPT, 0o755)]),
                "unsafe path",
            ),
            (
                tar_gz(&[tar_entry("/etc/neha", REGULAR, "", SCRIPT, 0o755)]),
                "unsafe path",
            ),
            (
                tar_gz(&[
                    tar_entry("neha-dir/neha", REGULAR, "", SCRIPT, 0o755),
                    tar_entry("neha-dir/README.md", REGULAR, "", b"x", 0o644),
                ]),
                "only the neha",
            ),
            (tar_gz(&[]), "holds no executable"),
        ] {
            std::fs::write(&archive, bad).unwrap();
            let _ = std::fs::remove_file(&dest);
            let error = extract_executable(&archive, &dest, MAX_ARTIFACT_BYTES).unwrap_err();
            assert!(
                matches!(error, UpdateError::Artifact(_)),
                "{reason}: {error}"
            );
            assert!(error.to_string().contains(reason), "{reason}: {error}");
        }
        // A decompression bomb is cut off at the limit.
        std::fs::write(
            &archive,
            tar_gz(&[tar_entry("neha", REGULAR, "", &vec![0_u8; 200_000], 0o755)]),
        )
        .unwrap();
        assert!(matches!(
            extract_executable(&archive, &dest, 1_000),
            Err(UpdateError::Artifact(_))
        ));
        // A corrupt archive is refused, never half-installed.
        std::fs::write(&archive, b"not a tar").unwrap();
        assert!(extract_executable(&archive, &dest, MAX_ARTIFACT_BYTES).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_signed_release_downloads_after_the_cache_warms_and_installs() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let (space_url, seen) =
            mock_space(Arc::new(release(UpdateSourceKind::Official, true)), 2, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let release = release(UpdateSourceKind::Official, true);
        let recorder = Arc::new(Recorder::default());
        let prepared = engine
            .prepare(&request(&release, false), recorder.as_ref(), never())
            .await
            .unwrap();
        assert_eq!(seen.manifest_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            seen.artifact_requests.load(Ordering::SeqCst),
            3,
            "two 202s, then the bytes"
        );
        assert_eq!(
            *seen.authorizations.lock().unwrap(),
            vec!["Bearer machine-token"; 4],
            "every request carries the Computer token"
        );
        assert_eq!(
            recorder.stages(),
            vec![
                neha::computer::UpdateStage::Downloading,
                neha::computer::UpdateStage::Verifying,
                neha::computer::UpdateStage::Installing
            ],
            "the manifest signature is checked before anything is downloaded"
        );
        let download_percentages: Vec<Option<u8>> = recorder
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.stage == neha::computer::UpdateStage::Downloading)
            .map(|p| p.progress_pct)
            .collect();
        assert_eq!(
            download_percentages.first(),
            Some(&None),
            "the stage is reported before the length is known"
        );
        assert!(
            download_percentages.contains(&Some(0)) && download_percentages.contains(&Some(100)),
            "{download_percentages:?}"
        );
        assert_eq!(prepared.resolved.source_kind, UpdateSourceKind::Official);
        let new_exe = prepared.new_exe.clone();
        assert_eq!(std::fs::read(&new_exe).unwrap(), SCRIPT);
        assert_is_executable(&new_exe);

        let exe = engine.current_exe().to_path_buf();
        use std::os::unix::fs::MetadataExt as _;
        let previous_inode = std::fs::metadata(&exe).unwrap().ino();
        let installed = engine.install(prepared, &request(&release, false)).unwrap();
        assert_eq!(
            std::fs::read(&exe).unwrap(),
            SCRIPT,
            "the new executable is in place"
        );
        assert_eq!(
            std::fs::read(&installed.backup_path).unwrap(),
            b"#!/bin/sh\nexit 0"
        );
        assert_eq!(
            std::fs::metadata(&installed.backup_path).unwrap().ino(),
            previous_inode
        );
        assert_ne!(std::fs::metadata(&exe).unwrap().ino(), previous_inode);
        let pending = PendingUpdate::read(&home.path().join("home"))
            .unwrap()
            .expect("the record is written");
        assert_eq!(pending, installed.pending);
        assert_eq!(pending.to_version, "2027.1.1");
        assert_eq!(
            pending.started_at, None,
            "the window begins when the new executable starts"
        );
        assert!(
            !home.path().join("bin").join("neha.new").exists(),
            "the staged copy was renamed"
        );
        // A confirmed update clears the record and the backup.
        super::confirm(&home.path().join("home"), &pending);
        assert_eq!(
            PendingUpdate::read(&home.path().join("home")).unwrap(),
            None
        );
        assert!(!installed.backup_path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_prerun_removes_the_staged_files_and_leaves_the_executable() {
        let home = tempfile::tempdir().unwrap();
        let original = fake_neha(home.path(), "exit 0");
        // The release's executable exits non-zero: a correct archive and
        // signature that cannot run is caught before anything is replaced.
        let broken = release(UpdateSourceKind::Official, true).with_archive(&tar_gz(&[tar_entry(
            "neha",
            REGULAR,
            "",
            b"#!/bin/sh\nexit 3\n",
            0o755,
        )]));
        let (space_url, _) = mock_space(Arc::new(broken.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let recorder = Arc::new(Recorder::default());
        let error = engine
            .prepare(&request(&broken, false), recorder.as_ref(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Prerun(_)), "{error}");
        assert_eq!(
            recorder.stages().last(),
            Some(&neha::computer::UpdateStage::Installing)
        );
        assert_eq!(
            std::fs::read(&original).unwrap(),
            b"#!/bin/sh\nexit 0",
            "the executable is untouched"
        );
        assert_eq!(
            bin_entries(home.path()),
            1,
            "no staged file is left beside the executable"
        );

        // An executable that never answers is cut off by the pre-run limit.
        let hanging =
            release(UpdateSourceKind::Official, true).with_archive(&tar_gz(&[tar_entry(
                "neha",
                REGULAR,
                "",
                b"#!/bin/sh\nsleep 30\n",
                0o755,
            )]));
        let (space_url, _) = mock_space(Arc::new(hanging.clone()), 0, None).await;
        let mut engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        engine.set_limits(Limits {
            prerun_timeout: Duration::from_millis(300),
            ..Limits::default()
        });
        let started = Instant::now();
        let error = engine
            .prepare(&request(&hanging, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Prerun(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(bin_entries(home.path()), 1);
        assert_eq!(std::fs::read(&original).unwrap(), b"#!/bin/sh\nexit 0");
    }

    /// How many files sit beside the fake executable.
    fn bin_entries(home: &Path) -> usize {
        std::fs::read_dir(home.join("bin"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
            })
            .count()
    }

    impl Release {
        /// The same release whose artifact bytes are `archive`.
        fn with_archive(&self, archive: &[u8]) -> Release {
            let mut next = release(self.envelope.source_kind, self.envelope.signature.is_some());
            next.archive = archive.to_vec();
            let artifact = next
                .manifest
                .artifacts
                .get_mut(&format!("{TARGET}/cli"))
                .unwrap();
            artifact.sha256 = sha256(archive);
            artifact.size = archive.len() as u64;
            next.envelope.manifest = next.manifest.clone();
            if next.envelope.signature.is_some() {
                next.envelope.signature = Some(
                    sign_manifest(&next.manifest, &signing_key_from_text(&hex_seed()).unwrap())
                        .unwrap(),
                );
            }
            next
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unsigned_tampered_or_pinned_release_is_refused_before_any_download() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let signed = release(UpdateSourceKind::Official, true);
        let unsigned = release(UpdateSourceKind::Official, false);
        let (space_url, seen) = mock_space(Arc::new(unsigned), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let error = engine
            .prepare(&request(&signed, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert_eq!(
            seen.artifact_requests.load(Ordering::SeqCst),
            0,
            "nothing is downloaded"
        );

        // A valid signature over bytes that differ from the archive: the digest
        // check catches it after the download.
        let tampered_archive = tar_gz(&[tar_entry(
            "neha",
            REGULAR,
            "",
            b"#!/bin/sh\nexit 0\n# evil\n",
            0o755,
        )]);
        let signed_good = release(UpdateSourceKind::Official, true);
        let (space_url, _) = mock_space(
            Arc::new(signed_good.clone()),
            0,
            Some((200, tampered_archive)),
        )
        .await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let recorder = Arc::new(Recorder::default());
        let error = engine
            .prepare(&request(&signed_good, false), recorder.as_ref(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert!(!home.path().join("bin").join("neha.new").exists());
        assert_eq!(
            bin_entries(home.path()),
            1,
            "the partial download is removed"
        );

        // The request pins a digest the manifest does not name.
        let (space_url, seen) =
            mock_space(Arc::new(release(UpdateSourceKind::Official, true)), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let mut pinned = request(&signed_good, false);
        pinned.expected_sha256 = Some("00".repeat(32));
        let error = engine
            .prepare(&pinned, &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_operator_release_uses_the_local_key_while_official_never_does() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let operator = release(UpdateSourceKind::Operator, true);
        let (space_url, seen) = mock_space(Arc::new(operator.clone()), 0, None).await;
        let trust = TrustPolicy {
            operator_verifying_key: Some(Ok(public_key())),
            ..TrustPolicy::default()
        };
        let engine = test_engine(&source(space_url), home.path(), trust);
        engine
            .prepare(&request(&operator, false), &Recorder::default(), never())
            .await
            .unwrap();
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 1);

        // A configured but invalid operator key fails closed; it does not
        // silently fall back to another trust root.
        let (space_url, seen) = mock_space(Arc::new(operator.clone()), 0, None).await;
        let trust = TrustPolicy {
            operator_verifying_key: Some(Ok("not a public key".to_owned())),
            ..TrustPolicy::default()
        };
        let engine = test_engine(&source(space_url), home.path(), trust);
        let error = engine
            .prepare(&request(&operator, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);

        // With no operator key configured, the built-in official key is the
        // fallback. The test verifier stands in for that built-in key.
        let (space_url, _) = mock_space(Arc::new(operator.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        engine
            .prepare(&request(&operator, false), &Recorder::default(), never())
            .await
            .unwrap();

        // Official always uses the official verifier, even when an unrelated
        // operator key is configured.
        let official = release(UpdateSourceKind::Official, true);
        let (space_url, _) = mock_space(Arc::new(official.clone()), 0, None).await;
        let trust = TrustPolicy {
            operator_verifying_key: Some(Err(super::ManifestError::VerifyingKeyInvalid)),
            ..TrustPolicy::default()
        };
        let engine = test_engine(&source(space_url), home.path(), trust);
        engine
            .prepare(&request(&official, false), &Recorder::default(), never())
            .await
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_space_build_needs_explicit_trust_and_a_pinned_digest() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let self_build = release(UpdateSourceKind::SelfBinary, false);
        let (space_url, seen) = mock_space(Arc::new(self_build.clone()), 0, None).await;
        let engine = test_engine(
            &source(space_url.clone()),
            home.path(),
            TrustPolicy::default(),
        );
        let error = engine
            .prepare(&request(&self_build, true), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);

        let engine = test_engine(
            &source(space_url),
            home.path(),
            TrustPolicy {
                trust_space_builds: true,
                ..TrustPolicy::default()
            },
        );
        let report = engine.check("/api/computer/update/manifest").await.unwrap();
        assert_eq!(report.source_kind, UpdateSourceKind::SelfBinary);
        assert_eq!(
            report.artifact_sha256,
            self_build.manifest.artifacts[&format!("{TARGET}/cli")].sha256
        );
        let error = engine
            .prepare(&request(&self_build, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(
            matches!(error, UpdateError::Refused(_)),
            "an unpinned Space build is refused: {error}"
        );
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
        let prepared = engine
            .prepare(&request(&self_build, true), &Recorder::default(), never())
            .await
            .unwrap();
        assert_eq!(prepared.resolved.source_kind, UpdateSourceKind::SelfBinary);
    }

    #[tokio::test]
    async fn a_release_without_an_artifact_for_this_platform_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let (space_url, seen) =
            mock_space(Arc::new(release(UpdateSourceKind::Official, true)), 0, None).await;
        let mut engine = UpdateEngine::with(
            source(space_url),
            home.path().join("neha"),
            home.path().to_path_buf(),
            "aarch64-apple-darwin".to_owned(),
            TrustPolicy::default(),
            Limits::default(),
        )
        .unwrap();
        engine.set_test_verifier(&public_key());
        let error = engine
            .check("/api/computer/update/manifest")
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert!(error.to_string().contains("aarch64-apple-darwin/cli"));
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_manifest_202_is_polled_until_the_envelope_is_ready() {
        let home = tempfile::tempdir().unwrap();
        let (space_url, seen) = mock_space_with_manifest_warmup(
            Arc::new(release(UpdateSourceKind::Official, true)),
            0,
            2,
            None,
        )
        .await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let report = engine.check("/api/computer/update/manifest").await.unwrap();
        assert_eq!(report.target_version, "2027.1.1");
        assert_eq!(seen.manifest_requests.load(Ordering::SeqCst), 3);
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn manifest_warmup_is_bounded_by_the_deadline() {
        let home = tempfile::tempdir().unwrap();
        let (space_url, seen) = mock_space_with_manifest_warmup(
            Arc::new(release(UpdateSourceKind::Official, true)),
            0,
            usize::MAX,
            None,
        )
        .await;
        let mut engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        engine.set_limits(Limits {
            max_manifest_warmup: Duration::from_millis(250),
            retry_after_default: Duration::from_millis(5),
            max_retry_after: Duration::from_millis(5),
            ..Limits::default()
        });
        let error = engine
            .check("/api/computer/update/manifest")
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Transport(_)), "{error}");
        assert!(seen.manifest_requests.load(Ordering::SeqCst) > 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_changed_manifest_target_is_refused_before_any_download() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let release = release(UpdateSourceKind::Official, true);
        let (space_url, seen) = mock_space(Arc::new(release.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let mut request = request(&release, false);
        request.target_version = "2027.1.2".to_owned();
        let error = engine
            .prepare(&request, &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
        request.target_version = "2027.1.1".to_owned();
        request.target_build_id = Some("another-build".to_owned());
        let error = engine
            .prepare(&request, &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_updater_lock_refuses_a_concurrent_prepare() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let release = release(UpdateSourceKind::Official, true);
        let (space_url, seen) = mock_space(Arc::new(release.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let _lock = UpdaterLock::acquire(&home.path().join("home")).unwrap();
        let error = engine
            .prepare(&request(&release, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert_eq!(seen.manifest_requests.load(Ordering::SeqCst), 0);
        assert!(!home.path().join("bin").join("neha.new").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pending_update_refuses_a_second_update_from_any_space() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let computer_home = home.path().join("home");
        PendingUpdate {
            request_id: "update-1".to_owned(),
            space_key: "https://a.example.com".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: home.path().join("bin").join("neha.prev"),
            ui_backup_path: None,
            started_at: None,
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        }
        .write(&computer_home)
        .unwrap();
        let release = release(UpdateSourceKind::Official, true);
        let (space_url, seen) = mock_space(Arc::new(release.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let error = engine
            .prepare(&request(&release, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Refused(_)), "{error}");
        assert!(
            error
                .to_string()
                .contains("pending confirmation or rollback")
        );
        assert_eq!(seen.manifest_requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_uncertain_swap_keeps_the_only_recovery_record() {
        let home = tempfile::tempdir().unwrap();
        let record = PendingUpdate {
            request_id: "update-1".to_owned(),
            space_key: "k".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: home.path().join("neha.prev"),
            ui_backup_path: None,
            started_at: None,
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        record.write(home.path()).unwrap();
        let error = swap_install_error(
            home.path(),
            super::SwapFailure {
                message: "current and backup are both unavailable".to_owned(),
                current_restored: false,
            },
        );
        assert!(matches!(error, UpdateError::Install(_)));
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), Some(record));

        let error = swap_install_error(
            home.path(),
            super::SwapFailure {
                message: "the current executable is intact".to_owned(),
                current_restored: true,
            },
        );
        assert!(matches!(error, UpdateError::Install(_)));
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_unix_swap_leaves_the_current_executable_intact() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("neha");
        let backup = home.path().join("neha.prev");
        std::fs::write(&current, b"old executable").unwrap();
        let failure = super::swap_executable(&current, &home.path().join("missing-new"), &backup)
            .unwrap_err();
        assert!(failure.current_restored);
        assert_eq!(std::fs::read(&current).unwrap(), b"old executable");
        assert!(!backup.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn check_reports_the_release_without_writing_and_escape_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let (space_url, seen) =
            mock_space(Arc::new(release(UpdateSourceKind::Official, true)), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let report = engine.check("/api/computer/update/manifest").await.unwrap();
        assert_eq!(
            report,
            CheckReport {
                current_version: neha::build_info::APP_VERSION.to_owned(),
                current_build_id: neha::build_info::build_id().map(str::to_owned),
                target_version: "2027.1.1".to_owned(),
                target_build_id: "def456".to_owned(),
                source_kind: UpdateSourceKind::Official,
                artifact_key: format!("{TARGET}/cli"),
                artifact_sha256: sha256(&good_archive()),
                artifact_size: good_archive().len() as u64,
                update_needed: true,
            }
        );
        assert_eq!(seen.manifest_requests.load(Ordering::SeqCst), 1);
        assert_eq!(seen.artifact_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read_dir(home.path()).unwrap().count(),
            0,
            "check writes nothing"
        );

        for escaping in [
            "https://evil.example/manifest.json",
            "//evil.example/m",
            "/api/../m",
        ] {
            assert!(
                matches!(engine.check(escaping).await, Err(UpdateError::Refused(_))),
                "{escaping}"
            );
        }
        assert_eq!(
            seen.manifest_requests.load(Ordering::SeqCst),
            1,
            "an escaping path is never requested"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_oversized_artifact_is_cut_off_and_the_size_limit_is_enforced() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let big = release(UpdateSourceKind::Official, true);
        // The manifest says 10 bytes but the Space sends 20: the engine stops
        // at the manifest's size.
        let (space_url, _) =
            mock_space(Arc::new(big.clone()), 0, Some((200, vec![7_u8; 20]))).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let recorder = Arc::new(Recorder::default());
        let error = engine
            .prepare(&request(&big, false), recorder.as_ref(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert_eq!(bin_entries(home.path()), 1);

        // The configured cap cuts a release the manifest honestly describes
        // too: an incompressible archive is read only up to the cap.
        let mut noise = vec![0_u8; 4_000];
        let mut state = 1_u32;
        for byte in &mut noise {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = u8::try_from(state >> 24).unwrap();
        }
        let archive = tar_gz(&[tar_entry("neha", REGULAR, "", &noise, 0o755)]);
        assert!(archive.len() > 1_000);
        let big = release(UpdateSourceKind::Official, true).with_archive(&archive);
        let (space_url, _) = mock_space(Arc::new(big.clone()), 0, None).await;
        let mut engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        engine.set_limits(Limits {
            max_artifact_bytes: 1_000,
            ..Limits::default()
        });
        let recorder = Arc::new(Recorder::default());
        let error = engine
            .prepare(&request(&big, false), recorder.as_ref(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
        assert!(error.to_string().contains("larger"), "{error}");
        assert_eq!(bin_entries(home.path()), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stopped_update_leaves_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let (space_url, _) =
            mock_space(Arc::new(release(UpdateSourceKind::Official, true)), 5, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let release = release(UpdateSourceKind::Official, true);
        let error = engine
            .prepare(&request(&release, false), &Recorder::default(), async {
                tokio::time::sleep(Duration::from_millis(300)).await;
            })
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Cancelled(_)), "{error}");
        assert_eq!(bin_entries(home.path()), 1);
    }

    /// The environment variable that turns the test binary into a restart probe.
    const PROBE_ENV: &str = "NEHA_TEST_RESTART_PROBE";
    /// Where the probe writes the files it restores, for the parent to check.
    const PROBE_HOME_ENV: &str = "NEHA_TEST_RESTART_HOME";

    /// A `neha` shell script standing in for an executable, exiting `code`.
    #[cfg(unix)]
    fn script(path: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_path_buf()
    }

    /// A restart must replace the whole process, so it is exercised in a
    /// child copy of this test binary: the child's exit status is the exec'd
    /// program's own, a restart the kernel refuses comes back as the child's
    /// report with the process still whole, and a rollback restores the
    /// previous executable before it restarts into it.
    #[cfg(unix)]
    #[test]
    fn a_restart_replaces_the_process_and_a_refused_one_is_reported() {
        let home = tempfile::tempdir().unwrap();
        for (mode, expected) in [("replaced", 7), ("denied", 3), ("rollback", 9)] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "daemon::update_engine::tests::exec_probe",
                    "--nocapture",
                ])
                .env(PROBE_ENV, mode)
                .env(PROBE_HOME_ENV, home.path())
                .status()
                .expect("the probe child starts");
            assert_eq!(status.code(), Some(expected), "probe {mode}");
        }
        // The rollback restored the previous executable, consumed the backup,
        // and marked the record before the restart into it.
        let current = std::fs::read(home.path().join("bin").join("neha")).unwrap();
        assert_eq!(current, b"#!/bin/sh\nexit 9");
        assert!(!home.path().join("bin").join("neha.prev").exists());
        let record = PendingUpdate::read(&home.path().join("home"))
            .unwrap()
            .unwrap();
        assert!(record.rolled_back);
        assert_eq!(record.outcome(), neha::computer::UpdateStage::RolledBack);
    }

    /// The child side of the probe above; it does nothing in a normal run.
    #[cfg(unix)]
    #[test]
    fn exec_probe() {
        let Ok(mode) = std::env::var(PROBE_ENV) else {
            return;
        };
        let home = PathBuf::from(std::env::var_os(PROBE_HOME_ENV).unwrap());
        match mode.as_str() {
            "replaced" => {
                let program = script(&home.join("exit7"), "exit 7");
                let error = exec_into_current(&program);
                eprintln!("exec did not replace the probe: {error}");
                std::process::exit(99);
            }
            "denied" => {
                let plain = tempfile::NamedTempFile::new_in(&home).unwrap();
                std::fs::write(plain.path(), "not a program").unwrap();
                let error = exec_into_current(plain.path());
                assert!(matches!(error, UpdateError::Install(_)), "{error}");
                assert!(error.to_string().contains("restarting"), "{error}");
                // The failed `exec` reset the signal dispositions; a write to
                // a closed pipe must still be an error, not the end of this
                // process.
                let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
                drop(reader);
                assert!(writer.write_all(b"still here").is_err());
                std::process::exit(3);
            }
            "rollback" => {
                // The previous executable exits 9; the new one in its place
                // exits 0, so the parent can tell which one ran.
                let current = script(&home.join("bin").join("neha"), "exit 9");
                let backup = backup_path(&current);
                std::fs::rename(&current, &backup).unwrap();
                script(&current, "exit 0 # the new executable");
                let computer_home = home.join("home");
                std::fs::create_dir_all(&computer_home).unwrap();
                let mut pending = PendingUpdate {
                    request_id: "update-1".to_owned(),
                    space_key: "k".to_owned(),
                    from_version: "2026.12.1".to_owned(),
                    to_version: "2027.1.1".to_owned(),
                    target_build_id: None,
                    backup_path: backup.clone(),
                    ui_backup_path: None,
                    started_at: Some(1_000),
                    rolled_back: false,
                    from_sha256: None,
                    to_sha256: None,
                };
                pending.write(&computer_home).unwrap();
                match rollback_and_restart(&computer_home, &mut pending, &current) {
                    Ok(never) => match never {},
                    Err(error) => {
                        eprintln!("the rollback did not restart: {error}");
                        std::process::exit(99);
                    }
                }
            }
            other => panic!("unknown probe {other}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_rollback_whose_backup_is_missing_leaves_the_record_for_the_next_start() {
        let home = tempfile::tempdir().unwrap();
        let current = script(
            &home.path().join("bin").join("neha"),
            "exit 0 # the new executable",
        );
        let computer_home = home.path().join("home");
        std::fs::create_dir_all(&computer_home).unwrap();
        let mut pending = PendingUpdate {
            request_id: "update-1".to_owned(),
            space_key: "k".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: None,
            backup_path: home.path().join("bin").join("neha.prev"),
            ui_backup_path: None,
            started_at: Some(1_000),
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        };
        pending.write(&computer_home).unwrap();
        let error = rollback_and_restart(&computer_home, &mut pending, &current).unwrap_err();
        assert!(matches!(error, UpdateError::Install(_)), "{error}");
        assert!(
            error.to_string().contains("could not be restored"),
            "{error}"
        );
        assert_eq!(
            std::fs::read(&current).unwrap(),
            b"#!/bin/sh\nexit 0 # the new executable"
        );
        let record = PendingUpdate::read(&computer_home).unwrap().unwrap();
        assert!(
            !record.rolled_back,
            "a restore that failed is not a rollback"
        );
        assert_eq!(record.started_at, Some(1_000));
    }

    #[test]
    fn production_limits_match_the_contract() {
        let limits = Limits::default();
        assert_eq!(limits.max_artifact_bytes, 256 * 1024 * 1024);
        assert_eq!(limits.prerun_timeout, Duration::from_secs(5));
        assert_eq!(limits.max_manifest_warmup, Duration::from_secs(10 * 60));
        assert_eq!(limits.max_warmup, Duration::from_secs(20 * 60));
        assert_eq!(IDLE_TIMEOUT, Duration::from_secs(10 * 60));
        assert_eq!(super::MAX_MANIFEST_WARMUP, limits.max_manifest_warmup);
        assert_eq!(super::MAX_WARMUP, limits.max_warmup);
    }

    #[test]
    fn explicit_space_build_trust_adds_to_the_environment_without_losing_the_operator_key() {
        let trust = TrustPolicy {
            operator_verifying_key: Some(Ok(public_key())),
            ..TrustPolicy::default()
        };
        let enabled = trust.clone().with_trust_space_builds(true);
        assert!(enabled.trust_space_builds);
        assert_eq!(enabled.operator_verifying_key, trust.operator_verifying_key);
        assert!(enabled.with_trust_space_builds(false).trust_space_builds);
    }

    #[tokio::test]
    async fn a_404_artifact_and_a_redirect_are_reported_not_followed() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let signed = release(UpdateSourceKind::Official, true);
        let (space_url, _) =
            mock_space(Arc::new(signed.clone()), 0, Some((404, b"gone".to_vec()))).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let error = engine
            .prepare(&request(&signed, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Transport(_)), "{error}");
        assert!(error.to_string().contains("404"), "{error}");

        let (space_url, _) = mock_space(Arc::new(signed.clone()), 0, Some((302, Vec::new()))).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let error = engine
            .prepare(&request(&signed, false), &Recorder::default(), never())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Transport(_)), "{error}");
        assert!(
            error.to_string().contains("302"),
            "a redirect is never followed: {error}"
        );
    }

    #[test]
    fn extract_executable_accepts_official_tarball_with_bundled_ui_and_refuses_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("official.tar.gz");
        {
            let file = std::fs::File::create(&archive_path).unwrap();
            let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            for (entry_path, bytes) in [
                ("neha-2026.12.2-linux-x86_64/neha", SCRIPT),
                ("neha-2026.12.2-linux-x86_64/ui/index.html", b"<html/>"),
                (
                    "neha-2026.12.2-linux-x86_64/ui/assets/app.js",
                    b"console.log(1);",
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_entry_type(tar::EntryType::Regular);
                tar.append_data(&mut header, entry_path, bytes).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let dest = dir.path().join("neha.new");
        extract_executable(&archive_path, &dest, 1024 * 1024).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), SCRIPT);

        let stray_path = dir.path().join("stray.tar.gz");
        {
            let file = std::fs::File::create(&stray_path).unwrap();
            let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            for (entry_path, bytes) in [
                ("neha-2026.12.2-linux-x86_64/neha", SCRIPT),
                ("neha-2026.12.2-linux-x86_64/other.bin", b"extra"),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_entry_type(tar::EntryType::Regular);
                tar.append_data(&mut header, entry_path, bytes).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let err = extract_executable(&stray_path, &dest, 1024 * 1024).unwrap_err();
        assert!(matches!(err, UpdateError::Artifact(_)), "{err}");

        // An oversized `ui/` entry must still hit the decompressed byte budget
        // (SCRIPT is 29 bytes, so 39 bytes lets `neha` pass and fails specifically
        // when accounting for the bundled `ui/` files).
        let bomb_err =
            extract_executable(&archive_path, &dest, SCRIPT.len() as u64 + 10).unwrap_err();
        assert!(matches!(bomb_err, UpdateError::Artifact(_)), "{bomb_err}");
    }

    #[test]
    fn a_debug_source_never_shows_the_token() {
        let debug = format!("{:?}", source("http://127.0.0.1:1".to_owned()));
        assert!(!debug.contains("machine-token"), "{debug}");
        assert!(debug.contains("[redacted]"));
    }

    #[tokio::test]
    async fn check_and_prepare_refuse_a_manifest_older_than_this_computer() {
        let home = tempfile::tempdir().unwrap();
        let mut older = release(UpdateSourceKind::Official, true);
        older.manifest.version = neha::build_info::APP_VERSION.to_owned();
        older.manifest.channel_version = neha::computer::CHANNEL_VERSION - 1;
        older.envelope.manifest = older.manifest.clone();
        older.envelope.signature = Some(
            sign_manifest(
                &older.manifest,
                &signing_key_from_text(&hex_seed()).unwrap(),
            )
            .unwrap(),
        );
        let expected_sha256 = sha256(&good_archive());
        let (space_url, seen) = mock_space(Arc::new(older), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());

        let report = engine.check("/api/computer/update/manifest").await.unwrap();
        assert!(
            !report.update_needed,
            "a lower-channel manifest must not be advertised as an available update"
        );

        let request = UpdateRequest::new(
            "downgrade-1".to_owned(),
            neha::build_info::APP_VERSION.to_owned(),
            Some("def456".to_owned()),
            "/api/computer/update/manifest".to_owned(),
            Some(expected_sha256),
        )
        .unwrap();
        let error = engine
            .prepare(&request, &Recorder::default(), std::future::pending())
            .await
            .expect_err("prepare must refuse a downgrade manifest");
        assert!(
            matches!(error, UpdateError::Refused(ref message) if message == neha::computer::UPDATE_DOWNGRADE_REFUSAL),
            "{error:?}"
        );
        assert_eq!(
            seen.artifact_requests.load(Ordering::SeqCst),
            0,
            "a refused downgrade never downloads the artifact"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn prerun_refuses_an_executable_whose_version_output_mismatches() {
        let home = tempfile::tempdir().unwrap();
        let original = fake_neha(home.path(), "exit 0");
        let wrong_version =
            release(UpdateSourceKind::Official, true).with_archive(&tar_gz(&[tar_entry(
                "neha",
                REGULAR,
                "",
                b"#!/bin/sh\necho neha 2026.1.0\n",
                0o755,
            )]));
        let (space_url, _) = mock_space(Arc::new(wrong_version.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());
        let error = engine
            .prepare(
                &request(&wrong_version, false),
                &Recorder::default(),
                never(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Prerun(_)), "{error}");
        assert!(error.to_string().contains("2027.1.1"), "{error}");
        assert_eq!(std::fs::read(&original).unwrap(), b"#!/bin/sh\nexit 0");
        assert_eq!(bin_entries(home.path()), 1);
    }

    #[cfg(unix)]
    #[test]
    fn copy_to_backup_preserves_contents_and_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("neha");
        let backup = dir.path().join("neha.prev");
        std::fs::write(&current, b"#!/bin/sh\necho old\n").unwrap();
        std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o750)).unwrap();

        super::copy_to_backup(&current, &backup).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), b"#!/bin/sh\necho old\n");
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert!(super::hard_link_needs_copy_fallback(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "EPERM"
        )));
        assert!(super::hard_link_needs_copy_fallback(&std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "EOPNOTSUPP"
        )));
    }

    #[test]
    fn tar_bombs_exceeding_entry_or_decompressed_header_limits_fail_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("neha.new");

        // Entry-count bomb: more than MAX_ARCHIVE_ENTRIES empty directory entries.
        let many_entries = dir.path().join("many-dirs.tar.gz");
        {
            let file = std::fs::File::create(&many_entries).unwrap();
            let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            for i in 0..=super::MAX_ARCHIVE_ENTRIES {
                let mut header = tar::Header::new_gnu();
                header.set_size(0);
                header.set_mode(0o755);
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, format!("d{i}"), std::io::empty())
                    .unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        let err = extract_executable(&many_entries, &dest, 1024 * 1024).unwrap_err();
        assert!(matches!(err, UpdateError::Artifact(_)), "{err}");

        // Stream decompression bomb: oversized directory headers exceeding
        // `max + MIN_TAR_HEADER_OVERHEAD` before entry count limit is reached.
        let big_stream = dir.path().join("big-stream.tar.gz");
        {
            let file = std::fs::File::create(&big_stream).unwrap();
            let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            for i in 0..300 {
                let mut header = tar::Header::new_gnu();
                header.set_size(0);
                header.set_mode(0o755);
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, format!("dir-{i}"), std::io::empty())
                    .unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        // 300 tar entries = ~153 KiB uncompressed, well over 1_000 + 64 KiB.
        let err = extract_executable(&big_stream, &dest, 1_000).unwrap_err();
        assert!(matches!(err, UpdateError::Artifact(_)), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sibling_ui_bundle_is_swapped_alongside_the_binary_and_restored_or_confirmed() {
        let home = tempfile::tempdir().unwrap();
        fake_neha(home.path(), "exit 0");
        let ui_dir = home.path().join("bin").join("ui");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(ui_dir.join("index.html"), b"<old/>").unwrap();

        let archive = tar_gz(&[
            tar_entry("neha-2027.1.1/neha", REGULAR, "", SCRIPT, 0o755),
            tar_entry("neha-2027.1.1/ui/index.html", REGULAR, "", b"<new/>", 0o644),
            tar_entry(
                "neha-2027.1.1/ui/assets/app.js",
                REGULAR,
                "",
                b"console.log(2);",
                0o644,
            ),
        ]);
        let with_ui = release(UpdateSourceKind::Official, true).with_archive(&archive);
        let (space_url, _) = mock_space(Arc::new(with_ui.clone()), 0, None).await;
        let engine = test_engine(&source(space_url), home.path(), TrustPolicy::default());

        let prepared = engine
            .prepare(&request(&with_ui, false), &Recorder::default(), never())
            .await
            .unwrap();
        let installed = engine.install(prepared, &request(&with_ui, false)).unwrap();
        assert_eq!(std::fs::read(ui_dir.join("index.html")).unwrap(), b"<new/>");
        assert_eq!(
            std::fs::read(ui_dir.join("assets").join("app.js")).unwrap(),
            b"console.log(2);"
        );
        let ui_backup = installed
            .pending
            .ui_backup_path
            .clone()
            .expect("ui backup recorded");
        assert_eq!(
            std::fs::read(ui_backup.join("index.html")).unwrap(),
            b"<old/>"
        );

        // Undoing restores both the binary and the previous `ui/` bundle.
        engine.undo(&installed).unwrap();
        drop(installed);
        assert_eq!(std::fs::read(ui_dir.join("index.html")).unwrap(), b"<old/>");
        assert!(!ui_backup.exists());

        // Re-install and confirm removes both backups.
        let prepared = engine
            .prepare(&request(&with_ui, false), &Recorder::default(), never())
            .await
            .unwrap();
        let installed = engine.install(prepared, &request(&with_ui, false)).unwrap();
        let ui_backup = installed
            .pending
            .ui_backup_path
            .clone()
            .expect("ui backup recorded");
        assert!(ui_backup.is_dir());
        super::confirm(&home.path().join("home"), &installed.pending);
        assert!(!ui_backup.exists());
        assert_eq!(std::fs::read(ui_dir.join("index.html")).unwrap(), b"<new/>");
    }
}
