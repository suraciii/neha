//! Same-origin Computer update distribution.
//!
//! Computers download their updates from the Space they already trust: the
//! Space serves a signed release manifest and proxies every archive through
//! a verified cache on its own origin, so a machine behind a national
//! firewall or an air-gapped network never needs GitHub. Three sources feed
//! one distributor, in priority order: an operator releases directory, the
//! official upstream behind a credential-free SSRF-guarded client, and — only
//! when the operator allows it — the Space's own executable for Computers on
//! the Space's own architecture.
//!
//! Every byte served reached the cache through one path: it streamed into a
//! scratch file, was hashed while it streamed, matched the digest the signed
//! manifest names, and only then was renamed into place. A request for an
//! artifact that is not cached yet starts exactly one background fill and
//! answers `202 Accepted` so the caller polls instead of holding a gateway
//! connection open past its timeout.

pub(crate) mod cache;
mod source;
mod ticket;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha_crypto::release_manifest::{ReleaseArtifact, UpdateManifestResponse};
use neha_record::store::RecordBackend;
use rand::Rng as _;
use sha2::{Digest as _, Sha256};
use tokio::sync::{OnceCell, OwnedSemaphorePermit};

use crate::config::ConfigError;
use crate::identity::ticket::PairLimiter;
use crate::secrets::Secrets;

use self::cache::{ArtifactCache, CacheError, CacheKey, Flight, Lookup};
use self::source::{
    MAX_CLI_ARTIFACT_BYTES, MAX_DESKTOP_FILE_BYTES, MAX_FEED_DOCUMENT_BYTES, Official, Operator,
    SignedRelease, TrustedSpaceBuild, Upstream, UpstreamError, digest_file, expected_of,
    trusted_space_build_release,
};

pub(crate) use self::cache::CachedArtifact;
pub(crate) use self::source::ReadStream;
pub use self::source::{
    ALLOW_TRUSTED_SPACE_BUILD_ENV, CACHE_DIR_ENV, DEFAULT_ARTIFACT_TIMEOUT, DEFAULT_MANIFEST_TTL,
    DEFAULT_UPSTREAM_TEMPLATE, DEFAULT_UPSTREAM_TIMEOUT, RELEASES_DIR_ENV, UPDATE_PUBKEY_ENV,
    UPDATE_UPSTREAM_ENV, UpstreamRefusal, validate_upstream_url,
};
pub use self::source::{ComputerUpdatesConfig, ComputerUpdatesEnv};
pub(crate) use self::ticket::{TicketError, ticket_from_request};

/// The same-origin relative path a Computer fetches the manifest envelope
/// from; the `ApplyUpdate` frame names it.
pub const MANIFEST_PATH: &str = "/api/computer/update/manifest";
/// The artifact route; `{target}/{kind}` follows it.
pub const ARTIFACT_PATH_PREFIX: &str = "/api/computer/update/artifact/";
/// The Desktop feed route; `{filename}` follows it.
pub const DESKTOP_PATH_PREFIX: &str = "/api/computer/update/desktop/";
/// The manifest's artifact kind for the CLI archive a OneClick Computer
/// installs.
pub const CLI_ARTIFACT_KIND: &str = "cli";
/// The reserved manifest namespace for Desktop feed files. Each key is
/// `desktop/{filename}`, so every `latest*.yml`, installer, and blockmap has
/// its own signed filename, SHA-256, and size.
pub const DESKTOP_ARTIFACT_KIND: &str = "desktop";
/// The reserved manifest namespace for the Desktop and Android installers the
/// public download routes serve. Each key is `client/{slot}`, and the Computer
/// update routes never distribute one.
pub const CLIENT_ARTIFACT_KIND: &str = "client";
/// How long a Desktop feed ticket authorizes downloads.
pub const DESKTOP_TICKET_TTL: Duration = ticket::TICKET_TTL;
/// The cache directory under the Space home when no override names one.
const CACHE_DIRECTORY: &str = "computer-updates/artifacts";
/// Background fills one Space runs at once; further fills wait their turn.
const FILL_SLOTS: usize = 4;
/// Artifact streams one Space serves at once.
const STREAM_SLOTS: usize = 8;
/// The longest target triple the routes accept.
const MAX_TARGET_TRIPLE_BYTES: usize = 64;

/// Why the Space cannot distribute an update.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// No source is configured: no usable key, no releases directory, and
    /// no allowance for the Space's own build.
    #[error("this Space distributes no Computer update")]
    NoSource,
    /// The release names no package for this Computer.
    #[error("no {kind} package for {target}")]
    NoArtifact { target: String, kind: String },
    /// A source is still being packed or preheated; the caller retries.
    #[error("the update package is still being prepared")]
    Preparing,
    /// A source is configured but unusable: unreadable files, a manifest
    /// that does not verify, or a bad configuration.
    #[error("the update source is unavailable: {0}")]
    Source(String),
    /// The upstream refused the request or failed.
    #[error("the update upstream is unavailable: {0}")]
    Upstream(String),
}

/// A CLI release one Computer can install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliUpdate {
    /// The manifest envelope, with its source and signature.
    pub envelope: UpdateManifestResponse,
    /// The same-origin path the archive downloads from.
    pub artifact_path: String,
    /// The digest the signed manifest names for this archive; the Computer
    /// refuses any bytes that differ.
    pub sha256: String,
    /// The archive's size in bytes.
    pub size: u64,
    /// The archive's file name.
    pub filename: String,
    /// Whether verified bytes are cached now. `false` means a background
    /// fill started and the Computer's download polls `202` until it lands.
    pub ready: bool,
}

/// A Desktop release the feed serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopUpdate {
    /// The release the feed belongs to.
    pub envelope: UpdateManifestResponse,
    /// The signed SHA-256 of the release's one Desktop installer. The ticket
    /// separately binds every feed file, including the installer and blockmap,
    /// to its own manifest digest and size.
    pub sha256: String,
    /// A fresh ticket authorizing the feed for [`DESKTOP_TICKET_TTL`]; the
    /// Desktop sends it as `Authorization: Bearer <ticket>`.
    pub ticket: String,
}

/// What the artifact route serves.
pub(crate) enum ArtifactOutcome {
    /// Verified bytes on local disk.
    Ready(CachedArtifact),
    /// A fill is running; the route answers `202`.
    Pending,
}

/// One Desktop feed file.
pub(crate) enum DesktopFile {
    /// A small feed document held in memory.
    Document(Arc<[u8]>),
    /// An installer on local disk.
    Artifact(CachedArtifact),
}

/// What the Desktop feed route serves.
pub(crate) enum DesktopOutcome {
    Ready(DesktopFile),
    Pending,
}

/// Why a background fill failed.
#[derive(Debug, thiserror::Error)]
enum FillError {
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Update(#[from] UpdateError),
    #[error("the operator file cannot be read: {0}")]
    Io(#[from] std::io::Error),
}

/// The one distributor a Space serves updates through.
pub struct ComputerUpdates {
    operator: Option<Operator>,
    official: Option<Official>,
    trusted_space_build: Option<TrustedSpaceBuild>,
    /// The Space's own release once its executable is packed.
    self_release: Arc<OnceCell<Result<Arc<SignedRelease>, UpdateError>>>,
    cache: Arc<ArtifactCache>,
    tickets: TicketAuthority,
    /// Feed documents (`latest*.yml`) fetched recently.
    feed_documents: tokio::sync::Mutex<FeedDocuments>,
    feed_ttl: Duration,
    /// Per-source-address request budget.
    limiter: Mutex<PairLimiter>,
    /// Cold official artifact requests already preparing their manifest.
    preparing: tokio::sync::Mutex<HashSet<(String, String)>>,
    /// Whether one cold manifest request already started the shared preheat.
    manifest_preparing: AtomicBool,
    fills: Arc<tokio::sync::Semaphore>,
    streams: Arc<tokio::sync::Semaphore>,
    /// Background fills that started and have not ended, for tests.
    fills_running: Arc<std::sync::atomic::AtomicUsize>,
    closed: Arc<AtomicBool>,
}

/// Feed documents (`latest*.yml`) with the moment each was fetched.
type FeedDocuments = HashMap<String, (Instant, Arc<[u8]>)>;

/// Issues and verifies Desktop feed tickets with a key only this Space's
/// secret derives.
struct TicketAuthority {
    secrets: Arc<Secrets>,
    record: Arc<dyn RecordBackend>,
    key: OnceCell<ticket::TicketKey>,
}

impl ComputerUpdates {
    /// Opens the distributor for one Space.
    ///
    /// `home_root` holds the cache unless the environment names another
    /// directory; `secrets` and `record` derive the Desktop ticket key the
    /// first time a ticket is issued; `target_triple` is the architecture
    /// this Space runs on, the only one its own build may reach.
    pub fn open(
        config: ComputerUpdatesConfig,
        home_root: &Path,
        secrets: Arc<Secrets>,
        record: Arc<dyn RecordBackend>,
        target_triple: &str,
    ) -> Result<Arc<Self>, ConfigError> {
        let exe = match config.allow_trusted_space_build {
            false => None,
            true => Some(std::env::current_exe().map_err(|error| {
                ConfigError::Invalid(format!(
                    "{ALLOW_TRUSTED_SPACE_BUILD_ENV}=1 but the Space executable cannot be located: {error}"
                ))
            })?),
        };
        let upstream = Upstream::new(config.security.clone()).map_err(|error| {
            ConfigError::Invalid(format!(
                "the Computer update upstream client cannot be opened: {error}"
            ))
        })?;
        Self::open_with_executable(
            config,
            home_root,
            secrets,
            record,
            target_triple,
            exe,
            upstream,
        )
    }

    /// Opens the distributor around one executable, which is what
    /// [`Self::open`] locates and a test substitutes.
    fn open_with_executable(
        config: ComputerUpdatesConfig,
        home_root: &Path,
        secrets: Arc<Secrets>,
        record: Arc<dyn RecordBackend>,
        target_triple: &str,
        exe: Option<std::path::PathBuf>,
        upstream: Upstream,
    ) -> Result<Arc<Self>, ConfigError> {
        let invalid = |message: String| ConfigError::Invalid(message);
        let cache_dir = config
            .cache_dir
            .clone()
            .unwrap_or_else(|| home_root.join(CACHE_DIRECTORY));
        let cache = Arc::new(ArtifactCache::open(cache_dir, config.cache_limit).map_err(
            |error| {
                invalid(format!(
                    "the Computer update cache cannot be opened: {error}"
                ))
            },
        )?);
        let official = config
            .official_key
            .map(|key| Official::new(config.upstream.clone(), key, upstream, config.manifest_ttl));
        let operator = config
            .operator_key
            .zip(config.releases_dir)
            .map(|(key, dir)| Operator::new(dir, key));
        let trusted_space_build = match (config.allow_trusted_space_build, exe) {
            (true, Some(exe)) => Some(TrustedSpaceBuild::new(target_triple.to_owned(), exe)),
            _ => None,
        };
        let this = Arc::new(Self {
            operator,
            official,
            trusted_space_build: trusted_space_build.clone(),
            self_release: Arc::new(OnceCell::new()),
            cache,
            tickets: TicketAuthority {
                secrets,
                record,
                key: OnceCell::new(),
            },
            feed_documents: tokio::sync::Mutex::new(FeedDocuments::new()),
            feed_ttl: config.manifest_ttl,
            limiter: Mutex::new(PairLimiter::default()),
            preparing: tokio::sync::Mutex::new(HashSet::new()),
            manifest_preparing: AtomicBool::new(false),
            fills: Arc::new(tokio::sync::Semaphore::new(FILL_SLOTS)),
            streams: Arc::new(tokio::sync::Semaphore::new(STREAM_SLOTS)),
            fills_running: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        });
        if let Some(trusted_space_build) = this.trusted_space_build.clone() {
            this.fill_started();
            tokio::spawn(pack_trusted_space_build(
                trusted_space_build,
                Arc::clone(&this.cache),
                Arc::clone(&this.self_release),
                Arc::clone(&this.closed),
                Arc::clone(&this.fills_running),
            ));
        }
        Ok(this)
    }

    /// Refuses new fills and tickets once the Space stops.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// The release this Space distributes now, choosing the first source
    /// that verifies.
    pub(crate) async fn current_release(&self) -> Result<Arc<SignedRelease>, UpdateError> {
        let mut last: Option<UpdateError> = None;
        if let Some(operator) = &self.operator {
            match operator.load() {
                Ok(release) => return Ok(Arc::new(release)),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::computer",
                        event = "computer.update.source_refused",
                        source = "operator",
                        error = %error,
                        "the operator releases directory cannot be served"
                    );
                    last = Some(error);
                }
            }
        }
        if let Some(official) = &self.official {
            match official.load().await {
                Ok(release) => return Ok(release),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::computer",
                        event = "computer.update.source_refused",
                        source = "official",
                        error = %error,
                        "the official upstream cannot be served"
                    );
                    last = Some(error);
                }
            }
        }
        if self.trusted_space_build.is_some() {
            return match self.self_release.get() {
                Some(result) => result.clone(),
                None => Err(UpdateError::Preparing),
            };
        }
        Err(last.unwrap_or(UpdateError::NoSource))
    }

    /// The envelope `GET /api/computer/update/manifest` serves.
    ///
    /// A cold official source never makes the HTTP handler wait for the
    /// network: it starts one bounded background preheat and reports
    /// `Preparing`, which the route maps to `202 + Retry-After`. The next poll
    /// receives the verified envelope once the shared cache is warm.
    pub async fn manifest_response(
        self: &Arc<Self>,
    ) -> Result<UpdateManifestResponse, UpdateError> {
        match self.ready_release() {
            Ok(release) => Ok(release.envelope()),
            Err(UpdateError::Preparing) if self.official.is_some() => {
                self.prepare_manifest().await;
                Err(UpdateError::Preparing)
            }
            Err(UpdateError::Preparing) => Err(UpdateError::Preparing),
            Err(error) => Err(error),
        }
    }

    /// Resolves the CLI release one OneClick Computer installs.
    ///
    /// Starts a background fill when the archive is not cached yet; the
    /// Computer's own download then polls the artifact route until it
    /// answers `200`.
    pub async fn resolve_cli(
        self: &Arc<Self>,
        target_triple: &str,
    ) -> Result<CliUpdate, UpdateError> {
        let release = self.current_release().await?;
        let (artifact, cached) = self
            .locate(&release, target_triple, CLI_ARTIFACT_KIND)
            .await?;
        Ok(CliUpdate {
            artifact_path: format!("{ARTIFACT_PATH_PREFIX}{target_triple}/{CLI_ARTIFACT_KIND}"),
            sha256: artifact.sha256,
            size: artifact.size,
            filename: artifact.filename,
            ready: cached.is_some(),
            envelope: release.envelope(),
        })
    }

    /// Resolves the Desktop release one Desktop-managed Computer updates
    /// through, with a fresh ticket bound to `request_id` and every declared
    /// feed file's verified identity.
    ///
    /// When `target_triple` is provided, multi-platform releases select the
    /// installer matching that Computer's platform. Any uncached installer and
    /// blockmap for that target are preheated in the background right away so
    /// `electron-updater` does not stall on a cold feed.
    pub async fn resolve_desktop(
        self: &Arc<Self>,
        request_id: &str,
        target_triple: Option<&str>,
    ) -> Result<DesktopUpdate, UpdateError> {
        let release = self.current_release().await?;
        let artifacts = desktop_artifacts(&release)?;
        let (installer_name, installer) = desktop_installer(&artifacts, target_triple)?;
        let installer_name = installer_name.to_owned();
        let sha256 = installer.sha256.clone();
        let blockmap_name = format!("{installer_name}.blockmap");
        if let Ok(namespace) = self.feed_namespace(&release) {
            self.warm_desktop_artifact(
                Arc::clone(&release),
                &namespace,
                &installer_name,
                installer,
            )
            .await;
            if let Some(blockmap) = artifacts.get(&blockmap_name) {
                self.warm_desktop_artifact(
                    Arc::clone(&release),
                    &namespace,
                    &blockmap_name,
                    blockmap,
                )
                .await;
            }
        }
        let files = artifacts
            .into_iter()
            .map(|(filename, artifact)| {
                (
                    filename,
                    ticket::TicketFile {
                        sha256: artifact.sha256,
                        size: artifact.size,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        Ok(DesktopUpdate {
            envelope: release.envelope(),
            sha256,
            ticket: self.desktop_ticket(request_id, &files).await?,
        })
    }

    /// Starts a background cache fill for one Desktop feed binary when absent.
    async fn warm_desktop_artifact(
        self: &Arc<Self>,
        release: Arc<SignedRelease>,
        namespace: &str,
        filename: &str,
        artifact: &ReleaseArtifact,
    ) {
        let key = CacheKey(format!("{namespace}/{filename}/{}", artifact.sha256));
        if let Lookup::Start(flight) = self.cache.lookup(&key).await {
            self.spawn_feed_fill(release, key, filename.to_owned(), artifact.clone(), flight);
        }
    }

    /// Issues a Desktop feed ticket valid for [`DESKTOP_TICKET_TTL`].
    async fn desktop_ticket(
        &self,
        request_id: &str,
        files: &BTreeMap<String, ticket::TicketFile>,
    ) -> Result<String, UpdateError> {
        self.tickets
            .key()
            .await?
            .issue(ticket::unix_now(), request_id, files)
            .map_err(|_| {
                UpdateError::Source("the Desktop update ticket cannot be issued".to_owned())
            })
    }

    /// Verifies the ticket one Desktop feed request carries.
    pub(crate) async fn verify_desktop_ticket(
        &self,
        ticket: &str,
    ) -> Result<ticket::VerifiedTicket, ticket::TicketError> {
        // A Space that cannot read its own key verifies nothing.
        self.tickets
            .key()
            .await
            .map_err(|_| ticket::TicketError::Invalid)?
            .verify(ticket, ticket::unix_now())
    }

    /// Looks one manifest artifact up in the cache, starting its fill when
    /// it is absent.
    ///
    /// A request outside the CLI namespace is refused before any source is
    /// consulted, so a cold official source never starts its manifest preheat
    /// for a Desktop or client entry.
    pub(crate) async fn artifact(
        self: &Arc<Self>,
        target_triple: &str,
        kind: &str,
    ) -> Result<ArtifactOutcome, UpdateError> {
        if !is_cli_artifact(target_triple, kind) {
            return Err(not_a_cli_artifact(target_triple, kind));
        }
        let release = match self.ready_release() {
            Ok(release) => release,
            Err(UpdateError::Preparing) if self.official.is_some() => {
                self.prepare_artifact(target_triple, kind).await;
                return Ok(ArtifactOutcome::Pending);
            }
            Err(UpdateError::Preparing) => return Ok(ArtifactOutcome::Pending),
            Err(error) => return Err(error),
        };
        let (_, cached) = self.locate(&release, target_triple, kind).await?;
        Ok(cached.map_or(ArtifactOutcome::Pending, ArtifactOutcome::Ready))
    }

    /// Loads only sources that can answer without waiting on the network. A
    /// cold official manifest reports `Preparing`; the artifact route then
    /// returns `202` before any upstream connection is made.
    fn ready_release(&self) -> Result<Arc<SignedRelease>, UpdateError> {
        let mut last = None;
        if let Some(operator) = &self.operator {
            match operator.load() {
                Ok(release) => return Ok(Arc::new(release)),
                Err(error) => last = Some(error),
            }
        }
        if let Some(official) = &self.official {
            match official.cached() {
                Some(Ok(release)) => return Ok(release),
                Some(Err(error)) => last = Some(error),
                None => return Err(UpdateError::Preparing),
            }
        }
        if self.trusted_space_build.is_some() {
            return match self.self_release.get() {
                Some(result) => result.clone(),
                None => Err(UpdateError::Preparing),
            };
        }
        Err(last.unwrap_or(UpdateError::NoSource))
    }

    /// Starts the one background manifest preheat shared by manifest polls,
    /// artifact polls, and command resolution. `Official::load` applies the
    /// hard total timeout and caches either the verified release or the
    /// structured failure.
    ///
    /// Manifest preparation is single-flight and does not acquire `this.fills`
    /// so slow artifact downloads cannot starve manifest refreshes.
    async fn prepare_manifest(self: &Arc<Self>) {
        if self.manifest_preparing.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = Arc::clone(self);
        this.fill_started();
        tokio::spawn(async move {
            let result = if this.closed.load(Ordering::SeqCst) {
                Err(UpdateError::Source("the Space is stopping".to_owned()))
            } else {
                this.current_release().await.map(|_| ())
            };
            if let Err(error) = result {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.update.manifest_preparation_refused",
                    error = %error,
                    "the cold Computer update manifest could not be prepared"
                );
            }
            this.manifest_preparing.store(false, Ordering::SeqCst);
            this.fill_ended();
        });
    }

    /// Starts one background manifest-and-artifact preparation for a cold
    /// official request, so concurrent polls do not each hold a gateway open.
    async fn prepare_artifact(self: &Arc<Self>, target_triple: &str, kind: &str) {
        let key = (target_triple.to_owned(), kind.to_owned());
        if !self.preparing.lock().await.insert(key.clone()) {
            return;
        }
        let this = Arc::clone(self);
        this.fill_started();
        tokio::spawn(async move {
            let result = if this.closed.load(Ordering::SeqCst) {
                Err(UpdateError::Source("the Space is stopping".to_owned()))
            } else {
                match this.current_release().await {
                    Ok(release) => this.locate(&release, &key.0, &key.1).await.map(|_| ()),
                    Err(error) => Err(error),
                }
            };
            if let Err(error) = result {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.update.preparation_refused",
                    target = %key.0,
                    kind = %key.1,
                    error = %error,
                    "a cold Computer update request could not be prepared"
                );
            }
            this.preparing.lock().await.remove(&key);
            this.fill_ended();
        });
    }

    /// Looks one Desktop feed file up, fetching a feed document or filling
    /// an installer when it is absent.
    pub(crate) async fn desktop_file(
        self: &Arc<Self>,
        filename: &str,
        verified: &ticket::VerifiedTicket,
    ) -> Result<DesktopOutcome, UpdateError> {
        let absent = || UpdateError::NoArtifact {
            target: DESKTOP_ARTIFACT_KIND.to_owned(),
            kind: "feed".to_owned(),
        };
        if !ticket::feed_filename_is_allowed(filename) {
            return Err(absent());
        }
        let bound = verified.files.get(filename).ok_or_else(absent)?;
        let release = match self.ready_release() {
            Ok(release) => release,
            Err(UpdateError::Preparing) if self.official.is_some() => {
                self.prepare_manifest().await;
                return Ok(DesktopOutcome::Pending);
            }
            Err(UpdateError::Preparing) => return Ok(DesktopOutcome::Pending),
            Err(error) => return Err(error),
        };
        let artifact = desktop_artifacts(&release)?
            .remove(filename)
            .ok_or_else(absent)?;
        if bound.sha256 != artifact.sha256 || bound.size != artifact.size {
            return Err(absent());
        }
        let namespace = self.feed_namespace(&release)?;
        if is_feed_document(filename) {
            let document = self.feed_document(&release, filename, &artifact).await?;
            return Ok(DesktopOutcome::Ready(DesktopFile::Document(document)));
        }
        let key = CacheKey(format!("{namespace}/{filename}/{}", artifact.sha256));
        match self.cache.lookup(&key).await {
            Lookup::Hit(stored)
                if stored.sha256 == artifact.sha256 && stored.size == artifact.size =>
            {
                Ok(DesktopOutcome::Ready(DesktopFile::Artifact(stored)))
            }
            Lookup::Hit(_) => Err(UpdateError::Source(
                "the cached Desktop update file does not match its manifest".to_owned(),
            )),
            Lookup::Pending => Ok(DesktopOutcome::Pending),
            Lookup::Failed(reason) => Err(UpdateError::Source(reason)),
            Lookup::Start(flight) => {
                self.spawn_feed_fill(release, key, filename.to_owned(), artifact, flight);
                Ok(DesktopOutcome::Pending)
            }
        }
    }

    /// Evicts a cached artifact whose backing file vanished on disk.
    pub(crate) async fn invalidate_artifact_path(&self, path: &Path) {
        self.cache.invalidate_path(path).await;
    }

    /// Counts one update request from `peer`; `false` when the address is
    /// over its per-minute budget.
    pub(crate) fn allows(&self, peer: IpAddr) -> bool {
        self.limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allows_poll(peer)
    }

    /// Takes one of the Space's artifact stream slots, or `None` when every
    /// slot streams; the permit returns when the response body drops.
    pub(crate) fn stream_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.streams).try_acquire_owned().ok()
    }

    /// Waits until every background fill that already started has ended.
    #[cfg(test)]
    pub(crate) async fn wait_for_fills(&self) {
        while self.fills_running.load(Ordering::SeqCst) > 0 {
            tokio::task::yield_now().await;
        }
    }

    /// Records that one background fill started.
    fn fill_started(&self) {
        self.fills_running.fetch_add(1, Ordering::SeqCst);
    }

    /// Records that one background fill ended.
    fn fill_ended(&self) {
        self.fills_running.fetch_sub(1, Ordering::SeqCst);
    }

    /// Finds the CLI artifact `{target}/{kind}` in `release` and its cached
    /// bytes.
    async fn locate(
        self: &Arc<Self>,
        release: &Arc<SignedRelease>,
        target_triple: &str,
        kind: &str,
    ) -> Result<(ReleaseArtifact, Option<CachedArtifact>), UpdateError> {
        if !is_cli_artifact(target_triple, kind) {
            return Err(not_a_cli_artifact(target_triple, kind));
        }
        let Some(artifact) = release
            .manifest
            .artifacts
            .get(&format!("{target_triple}/{kind}"))
        else {
            return Err(not_a_cli_artifact(target_triple, kind));
        };
        let key = release.artifact_key(target_triple, kind, artifact);
        let cached = match self.cache.lookup(&key).await {
            Lookup::Hit(stored) => Some(stored),
            Lookup::Pending => None,
            Lookup::Failed(reason) => return Err(UpdateError::Source(reason)),
            Lookup::Start(flight) => {
                self.spawn_fill(
                    Arc::clone(release),
                    key,
                    target_triple.to_owned(),
                    kind.to_owned(),
                    flight,
                );
                None
            }
        };
        Ok((artifact.clone(), cached))
    }

    /// Starts the one background fill registered for `key`.
    fn spawn_fill(
        self: &Arc<Self>,
        release: Arc<SignedRelease>,
        key: CacheKey,
        target_triple: String,
        kind: String,
        flight: Arc<Flight>,
    ) {
        let this = Arc::clone(self);
        this.fill_started();
        tokio::spawn(async move {
            let _permit = this.fills.acquire().await;
            let outcome = if this.closed.load(Ordering::SeqCst) {
                Err(FillError::Update(UpdateError::Source(
                    "the Space is stopping".to_owned(),
                )))
            } else {
                this.fill(&release, &key, &target_triple, &kind).await
            };
            this.settle(&key, flight, outcome).await;
        });
    }

    fn spawn_feed_fill(
        self: &Arc<Self>,
        release: Arc<SignedRelease>,
        key: CacheKey,
        filename: String,
        artifact: ReleaseArtifact,
        flight: Arc<Flight>,
    ) {
        let this = Arc::clone(self);
        this.fill_started();
        tokio::spawn(async move {
            let _permit = this.fills.acquire().await;
            let outcome = if this.closed.load(Ordering::SeqCst) {
                Err(FillError::Update(UpdateError::Source(
                    "the Space is stopping".to_owned(),
                )))
            } else {
                this.fill_feed_file(&release, &key, &filename, &artifact)
                    .await
            };
            this.settle(&key, flight, outcome).await;
        });
    }

    /// Records a fill's outcome for every waiter and the cooldown.
    async fn settle(
        &self,
        key: &CacheKey,
        flight: Arc<Flight>,
        outcome: Result<CachedArtifact, FillError>,
    ) {
        match &outcome {
            Ok(stored) => {
                tracing::info!(
                    target: "neha::computer",
                    event = "computer.update.artifact_cached",
                    kind = key.0.as_str(),
                    size = stored.size,
                    "a Computer update artifact was verified and cached"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.update.artifact_refused",
                    kind = key.0.as_str(),
                    error = %error,
                    "a Computer update artifact could not be cached"
                );
            }
        }
        self.cache
            .finish(key, flight, outcome.map_err(|error| error.to_string()))
            .await;
        self.fill_ended();
    }

    /// Downloads or packs one manifest artifact into the cache, verifying
    /// it against the manifest that names it.
    async fn fill(
        &self,
        release: &SignedRelease,
        key: &CacheKey,
        target_triple: &str,
        kind: &str,
    ) -> Result<CachedArtifact, FillError> {
        let artifact = release
            .manifest
            .artifacts
            .get(&format!("{target_triple}/{kind}"))
            .ok_or_else(|| UpdateError::NoArtifact {
                target: target_triple.to_owned(),
                kind: kind.to_owned(),
            })?;
        let expected = expected_of(artifact);
        let cap = MAX_CLI_ARTIFACT_BYTES;
        match release.kind {
            neha_crypto::release_manifest::UpdateSourceKind::Operator => {
                let path = self
                    .operator
                    .as_ref()
                    .map(|operator| operator.file_path(&artifact.filename))
                    .ok_or(UpdateError::NoSource)?;
                let file = tokio::fs::File::open(path).await?;
                Ok::<CachedArtifact, FillError>(
                    self.cache
                        .store(key, Some(&expected), &artifact.filename, cap, file)
                        .await?,
                )
            }
            neha_crypto::release_manifest::UpdateSourceKind::Official => {
                let official = self.official.as_ref().ok_or(UpdateError::NoSource)?;
                let url = official.file_url(&artifact.filename)?;
                let stored = tokio::time::timeout(official.http().artifact_timeout(), async {
                    let body = official
                        .http()
                        .get_body(&url)
                        .await
                        .map_err(UpstreamError::into_update_error)?;
                    Ok::<CachedArtifact, FillError>(
                        self.cache
                            .store(key, Some(&expected), &artifact.filename, cap, body)
                            .await?,
                    )
                })
                .await
                .map_err(|_| {
                    FillError::Update(UpdateError::Upstream(UpstreamError::Timeout.to_string()))
                })??;
                Ok(stored)
            }
            neha_crypto::release_manifest::UpdateSourceKind::TrustedSpaceBuild => {
                // The packed archive was evicted; the same executable packs
                // to the same bytes, so the manifest digest still matches.
                let trusted_space_build = self
                    .trusted_space_build
                    .clone()
                    .ok_or(UpdateError::NoSource)?;
                let cache = Arc::clone(&self.cache);
                let packed = tokio::task::spawn_blocking(move || trusted_space_build.pack(&cache))
                    .await
                    .map_err(|_| {
                        UpdateError::Source("the Space executable could not be packed".to_owned())
                    })??;
                let file = tokio::fs::File::open(&packed.incoming).await?;
                let stored = self
                    .cache
                    .store(key, Some(&expected), &artifact.filename, cap, file)
                    .await;
                let _ = tokio::fs::remove_file(&packed.incoming).await;
                Ok(stored?)
            }
        }
    }

    /// Fetches one Desktop feed installer into the cache.
    async fn fill_feed_file(
        &self,
        release: &SignedRelease,
        key: &CacheKey,
        filename: &str,
        artifact: &ReleaseArtifact,
    ) -> Result<CachedArtifact, FillError> {
        let expected = expected_of(artifact);
        match release.kind {
            neha_crypto::release_manifest::UpdateSourceKind::Operator => {
                let path = self
                    .operator
                    .as_ref()
                    .map(|operator| operator.file_path(filename))
                    .ok_or(UpdateError::NoSource)?;
                let file = tokio::fs::File::open(path).await?;
                Ok(self
                    .cache
                    .store(key, Some(&expected), filename, MAX_DESKTOP_FILE_BYTES, file)
                    .await?)
            }
            neha_crypto::release_manifest::UpdateSourceKind::Official => {
                let official = self.official.as_ref().ok_or(UpdateError::NoSource)?;
                let url = official.file_url(filename)?;
                let stored = tokio::time::timeout(official.http().artifact_timeout(), async {
                    let body = official
                        .http()
                        .get_body(&url)
                        .await
                        .map_err(UpstreamError::into_update_error)?;
                    Ok::<CachedArtifact, FillError>(
                        self.cache
                            .store(key, Some(&expected), filename, MAX_DESKTOP_FILE_BYTES, body)
                            .await?,
                    )
                })
                .await
                .map_err(|_| {
                    FillError::Update(UpdateError::Upstream(UpstreamError::Timeout.to_string()))
                })??;
                Ok(stored)
            }
            neha_crypto::release_manifest::UpdateSourceKind::TrustedSpaceBuild => {
                Err(UpdateError::NoArtifact {
                    target: DESKTOP_ARTIFACT_KIND.to_owned(),
                    kind: "feed".to_owned(),
                }
                .into())
            }
        }
    }

    /// Returns a feed document, reusing one fetched within the TTL.
    ///
    /// Releases `self.feed_documents` before performing disk or upstream I/O so
    /// one slow fetch never blocks other platforms' feed requests.
    async fn feed_document(
        &self,
        release: &SignedRelease,
        filename: &str,
        artifact: &ReleaseArtifact,
    ) -> Result<Arc<[u8]>, UpdateError> {
        let cache_key = format!("{filename}/{}", artifact.sha256);
        {
            let documents = self.feed_documents.lock().await;
            if let Some((fetched_at, bytes)) = documents.get(&cache_key)
                && fetched_at.elapsed() < self.feed_ttl
            {
                return Ok(Arc::clone(bytes));
            }
        }
        let bytes: Vec<u8> = match release.kind {
            neha_crypto::release_manifest::UpdateSourceKind::Operator => {
                let operator = self.operator.as_ref().ok_or(UpdateError::NoSource)?;
                let bytes = tokio::fs::read(operator.file_path(filename))
                    .await
                    .map_err(|error| {
                        UpdateError::Source(format!(
                            "the operator feed document cannot be read: {error}"
                        ))
                    })?;
                if bytes.len() as u64 > MAX_FEED_DOCUMENT_BYTES {
                    return Err(UpdateError::Source(
                        "the operator feed document is too large".to_owned(),
                    ));
                }
                bytes
            }
            neha_crypto::release_manifest::UpdateSourceKind::Official => {
                let official = self.official.as_ref().ok_or(UpdateError::NoSource)?;
                let url = official.file_url(filename)?;
                official
                    .http()
                    .get_bytes(&url, MAX_FEED_DOCUMENT_BYTES)
                    .await
                    .map_err(UpstreamError::into_update_error)?
            }
            neha_crypto::release_manifest::UpdateSourceKind::TrustedSpaceBuild => {
                return Err(UpdateError::NoArtifact {
                    target: DESKTOP_ARTIFACT_KIND.to_owned(),
                    kind: "feed".to_owned(),
                });
            }
        };
        verify_desktop_document(&bytes, artifact)?;
        let bytes: Arc<[u8]> = bytes.into();
        self.feed_documents
            .lock()
            .await
            .insert(cache_key, (Instant::now(), Arc::clone(&bytes)));
        Ok(bytes)
    }

    /// The cache namespace one release's Desktop feed files live under.
    fn feed_namespace(&self, release: &SignedRelease) -> Result<String, UpdateError> {
        match release.kind {
            neha_crypto::release_manifest::UpdateSourceKind::Operator => self
                .operator
                .as_ref()
                .map(|operator| format!("desktop/operator/{}", operator.dir().display())),
            neha_crypto::release_manifest::UpdateSourceKind::Official => {
                self.official.as_ref().map(|official| {
                    format!(
                        "desktop/official/{}",
                        official.base().as_str().trim_end_matches('/')
                    )
                })
            }
            neha_crypto::release_manifest::UpdateSourceKind::TrustedSpaceBuild => None,
        }
        .ok_or_else(|| UpdateError::NoArtifact {
            target: DESKTOP_ARTIFACT_KIND.to_owned(),
            kind: "feed".to_owned(),
        })
    }
}

impl TicketAuthority {
    /// The ticket key, created in the Space's secret store on first use.
    ///
    /// Every Pod of a Cluster reads the same row, so a ticket one Pod issues
    /// verifies on the Pod that serves the download.
    async fn key(&self) -> Result<&ticket::TicketKey, UpdateError> {
        self.key
            .get_or_try_init(|| async {
                const NAME: &str = "computer-updates:desktop-ticket-key";
                let unavailable = |message: String| UpdateError::Source(message);
                let mut candidate = [0_u8; 32];
                rand::rng().fill_bytes(&mut candidate);
                let sealed = self
                    .secrets
                    .seal_named_secret(NAME, &candidate)
                    .map_err(|error| {
                        unavailable(format!("the Desktop ticket key cannot be sealed: {error}"))
                    })?;
                let stored = self
                    .record
                    .get_or_create_secret(NAME.to_owned(), sealed)
                    .await
                    .map_err(|error| {
                        unavailable(format!("the Desktop ticket key cannot be stored: {error}"))
                    })?;
                let plain = self.secrets.open_named(NAME, &stored).map_err(|error| {
                    unavailable(format!("the Desktop ticket key cannot be opened: {error}"))
                })?;
                let bytes: [u8; 32] = plain
                    .as_slice()
                    .try_into()
                    .map_err(|_| unavailable("the Desktop ticket key is malformed".to_owned()))?;
                Ok(ticket::TicketKey::new(bytes))
            })
            .await
    }
}

/// Packs the Space's own executable once and publishes the release it
/// makes, or the reason it could not.
async fn pack_trusted_space_build(
    trusted_space_build: TrustedSpaceBuild,
    cache: Arc<ArtifactCache>,
    release: Arc<OnceCell<Result<Arc<SignedRelease>, UpdateError>>>,
    closed: Arc<AtomicBool>,
    fills_running: Arc<std::sync::atomic::AtomicUsize>,
) {
    let outcome = pack_trusted_space_build_into(&trusted_space_build, &cache, &closed).await;
    let _ = release.set(outcome);
    fills_running.fetch_sub(1, Ordering::SeqCst);
}

async fn pack_trusted_space_build_into(
    trusted_space_build: &TrustedSpaceBuild,
    cache: &Arc<ArtifactCache>,
    closed: &Arc<AtomicBool>,
) -> Result<Arc<SignedRelease>, UpdateError> {
    let source = "the Space's own executable could not be packed: ";
    let packed = tokio::task::spawn_blocking({
        let cache = Arc::clone(cache);
        let trusted_space_build = trusted_space_build.clone();
        move || trusted_space_build.pack(&cache)
    })
    .await
    .unwrap_or_else(|_| {
        Err(UpdateError::Source(format!(
            "{source}the packing task did not finish"
        )))
    })?;
    if closed.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&packed.incoming);
        return Err(UpdateError::Source("the Space is stopping".to_owned()));
    }
    // The manifest names the archive's digest, so the archive is hashed
    // first and then lands in the cache under the key that digest makes,
    // through the same verifying store every other artifact takes.
    let digest = tokio::task::spawn_blocking({
        let incoming = packed.incoming.clone();
        move || digest_file(&incoming)
    })
    .await
    .map_err(|_| UpdateError::Source(format!("{source}the hashing task did not finish")))?
    .map_err(|error| UpdateError::Source(format!("{source}{error}")))?;
    let artifact = ReleaseArtifact {
        filename: packed.filename.clone(),
        sha256: digest.0,
        size: digest.1,
    };
    let release = Arc::new(trusted_space_build_release(&packed, &artifact));
    let key = release.artifact_key(&packed.target_triple, CLI_ARTIFACT_KIND, &artifact);
    let stored = match tokio::fs::File::open(&packed.incoming).await {
        Ok(file) => {
            cache
                .store(
                    &key,
                    Some(&expected_of(&artifact)),
                    &artifact.filename,
                    MAX_CLI_ARTIFACT_BYTES,
                    file,
                )
                .await
        }
        // A store renames its input into place; the scratch copy only
        // remains when the store did not run.
        Err(error) => Err(CacheError::Io(error)),
    };
    let _ = tokio::fs::remove_file(&packed.incoming).await;
    match stored {
        Ok(stored) => {
            tracing::info!(
                target: "neha::computer",
                event = "computer.update.trusted_space_build_packed",
                size = stored.size,
                "the Space's own executable was packed for Computers on its architecture"
            );
            Ok(release)
        }
        Err(error) => Err(UpdateError::Source(format!(
            "{source}the archive could not be cached: {error}"
        ))),
    }
}

/// Whether `{target}/{kind}` names a CLI archive a Computer installs: the kind
/// is [`CLI_ARTIFACT_KIND`] and the target is a target triple, never one of
/// the reserved namespaces [`DESKTOP_ARTIFACT_KIND`] and
/// [`CLIENT_ARTIFACT_KIND`]. The manifest envelope and the artifact route
/// share this one rule, so the envelope never advertises a key the route
/// refuses.
fn is_cli_artifact(target_triple: &str, kind: &str) -> bool {
    kind == CLI_ARTIFACT_KIND
        && !target_triple.is_empty()
        && target_triple != DESKTOP_ARTIFACT_KIND
        && target_triple != CLIENT_ARTIFACT_KIND
        && target_triple.len() <= MAX_TARGET_TRIPLE_BYTES
        && target_triple.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

/// The refusal every non-CLI `{target}/{kind}` request answers.
fn not_a_cli_artifact(target_triple: &str, kind: &str) -> UpdateError {
    UpdateError::NoArtifact {
        target: target_triple.to_owned(),
        kind: kind.to_owned(),
    }
}

/// The signed `desktop/{filename}` entries one release makes available to
/// `electron-updater`. A release without a feed document has no usable Desktop
/// update path and fails closed.
fn desktop_artifacts(
    release: &SignedRelease,
) -> Result<BTreeMap<String, ReleaseArtifact>, UpdateError> {
    let absent = || UpdateError::NoArtifact {
        target: DESKTOP_ARTIFACT_KIND.to_owned(),
        kind: "feed".to_owned(),
    };
    let mut files = BTreeMap::new();
    for (key, artifact) in &release.manifest.artifacts {
        let Some((namespace, filename)) = key.split_once('/') else {
            continue;
        };
        if namespace != DESKTOP_ARTIFACT_KIND {
            continue;
        }
        if filename != artifact.filename || !ticket::feed_filename_is_allowed(filename) {
            return Err(UpdateError::Source(
                "a Desktop manifest entry does not name its bare feed file".to_owned(),
            ));
        }
        files.insert(filename.to_owned(), artifact.clone());
    }
    if files.is_empty() || !files.keys().any(|filename| is_feed_document(filename)) {
        return Err(absent());
    }
    Ok(files)
}

/// Selects the one installer whose bytes `expected_sha256` pins.
///
/// When `target_triple` is supplied, multi-platform manifests pick the
/// installer belonging to that OS/architecture (`windows` -> `.exe`,
/// `aarch64-apple-darwin` -> `arm64` `.zip`, `x86_64-apple-darwin` -> `x64`
/// `.zip`). A manifest with multiple installers and no matching target fails
/// closed instead of guessing.
fn desktop_installer<'a>(
    files: &'a BTreeMap<String, ReleaseArtifact>,
    target_triple: Option<&str>,
) -> Result<(&'a str, &'a ReleaseArtifact), UpdateError> {
    let installers: Vec<(&str, &ReleaseArtifact)> = files
        .iter()
        .filter(|(filename, _)| is_desktop_installer(filename))
        .map(|(filename, artifact)| (filename.as_str(), artifact))
        .collect();
    if installers.is_empty() {
        return Err(UpdateError::NoArtifact {
            target: target_triple.unwrap_or(DESKTOP_ARTIFACT_KIND).to_owned(),
            kind: "installer".to_owned(),
        });
    }
    if let Some(triple) = target_triple {
        let matched: Vec<(&str, &ReleaseArtifact)> = installers
            .iter()
            .copied()
            .filter(|(filename, _)| desktop_installer_matches_target(filename, triple))
            .collect();
        match matched.as_slice() {
            [only] => return Ok(*only),
            [first, ..] => {
                // Prefer `.zip` over `.dmg` when both exist for macOS auto-update.
                let zips: Vec<(&str, &ReleaseArtifact)> = matched
                    .iter()
                    .copied()
                    .filter(|(filename, _)| filename.to_ascii_lowercase().ends_with(".zip"))
                    .collect();
                if let [only_zip] = zips.as_slice() {
                    return Ok(*only_zip);
                }
                let _ = first;
                return Err(UpdateError::Source(format!(
                    "the Desktop release names more than one installer for {triple}"
                )));
            }
            [] => {
                return Err(UpdateError::NoArtifact {
                    target: triple.to_owned(),
                    kind: "installer".to_owned(),
                });
            }
        }
    }
    match installers.as_slice() {
        [only] => Ok(*only),
        _ => Err(UpdateError::Source(
            "the Desktop release names more than one installer; a target is required".to_owned(),
        )),
    }
}

/// Whether a Desktop installer filename belongs to `target_triple`.
fn desktop_installer_matches_target(filename: &str, target_triple: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    if target_triple.contains("windows") {
        lower.ends_with(".exe")
    } else if target_triple == "aarch64-apple-darwin" {
        (lower.ends_with(".zip") || lower.ends_with(".dmg"))
            && (lower.contains("mac-arm64") || lower.contains("arm64"))
    } else if target_triple == "x86_64-apple-darwin" {
        (lower.ends_with(".zip") || lower.ends_with(".dmg"))
            && (lower.contains("mac-x64") || lower.contains("x64"))
    } else {
        false
    }
}

/// Verifies a feed document before it enters the in-memory TTL cache or reaches
/// Electron. The signed manifest, not the feed's own claims, is authoritative.
fn verify_desktop_document(bytes: &[u8], artifact: &ReleaseArtifact) -> Result<(), UpdateError> {
    let digest = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if bytes.len() as u64 != artifact.size || digest != artifact.sha256 {
        return Err(UpdateError::Source(
            "the Desktop feed document does not match its signed manifest".to_owned(),
        ));
    }
    Ok(())
}

/// Returns whether `filename` is a feed document rather than an installer.
fn is_feed_document(filename: &str) -> bool {
    filename.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("yml") || extension.eq_ignore_ascii_case("yaml")
    })
}

/// Whether a whitelisted Desktop feed file is an installer rather than a feed
/// document or its sidecar blockmap.
fn is_desktop_installer(filename: &str) -> bool {
    !is_feed_document(filename)
        && filename
            .rsplit_once('.')
            .is_some_and(|(_, extension)| !extension.eq_ignore_ascii_case("blockmap"))
}

#[cfg(test)]
mod tests;
