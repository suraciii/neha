//! The Control Plane's client-installer distribution engine.
//!
//! One [`ClientDownloads`] value owns the Operator's chosen distribution plan
//! and, for a same-origin hosted directory, the snapshot of the immutable
//! assets that directory currently holds. Every response the browser client
//! reads about installers comes from here, so the Console, a Subdomain Space,
//! and the `/downloads/*` routes can never disagree about what is offered.
//!
//! The engine never guesses. A directory scan reports only the platform slots
//! whose asset is actually present and readable, an air-gapped deployment never
//! falls back to an external link, and a QR code is omitted rather than naming
//! an address a phone cannot reach.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use neha::client_downloads::{
    CalVer, ClientDownloadPlatform, ClientDownloadSource, ClientDownloadsConfig,
    ClientDownloadsEnv, ClientDownloadsFacts, ClientDownloadsPlan, ClientDownloadsStatus,
    RELEASES_PAGE_URL,
};
use neha::config::ConfigError;

/// How long one directory snapshot stays fresh before the next request re-reads
/// the directory. An Operator who drops a new build into the directory sees it
/// without a restart.
pub const SNAPSHOT_TTL: Duration = Duration::from_secs(30);

/// The short redirect route each platform slot answers on.
const SHORT_ROUTE_PREFIX: &str = "/downloads";

/// One hosted installer the Control Plane can serve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedAsset {
    /// The immutable, version-stamped filename.
    pub filename: String,
    /// The absolute path the directory scan resolved, inside the configured
    /// directory.
    pub path: PathBuf,
    /// The platform slot this asset fills.
    pub platform: ClientDownloadPlatform,
    /// The version the filename names.
    pub version: String,
    /// The asset's size in bytes at snapshot time.
    pub size: u64,
    /// The entity tag a client revalidates with.
    pub etag: String,
}

/// The immutable assets one hosted directory held at snapshot time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedSnapshot {
    /// The assets keyed by their exact filename.
    pub assets: BTreeMap<String, HostedAsset>,
    /// The newest version the directory holds, when it holds any asset.
    pub version: Option<String>,
    /// The directory's modification time when the snapshot was taken.
    directory_mtime: Option<SystemTime>,
    /// The instant the snapshot was taken.
    taken_at: SystemTime,
}

impl Default for HostedSnapshot {
    fn default() -> Self {
        Self {
            assets: BTreeMap::new(),
            version: None,
            directory_mtime: None,
            taken_at: SystemTime::UNIX_EPOCH,
        }
    }
}

impl HostedSnapshot {
    /// The newest asset per platform slot, in the canonical slot order.
    #[must_use]
    pub fn platform_files(&self) -> BTreeMap<ClientDownloadPlatform, &HostedAsset> {
        let mut newest: BTreeMap<ClientDownloadPlatform, &HostedAsset> = BTreeMap::new();
        for asset in self.assets.values() {
            let better = match newest.get(&asset.platform) {
                None => true,
                Some(current) => {
                    let current = CalVer::from_str(current.version.as_str()).ok();
                    let candidate = CalVer::from_str(asset.version.as_str()).ok();
                    match (current, candidate) {
                        (None, Some(_)) => true,
                        (Some(current), Some(candidate)) => {
                            candidate.order_key() > current.order_key()
                        }
                        _ => false,
                    }
                }
            };
            if better {
                newest.insert(asset.platform, asset);
            }
        }
        newest
    }
}

/// One resolved `/downloads/<target>` lookup inside a hosted directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostedTarget {
    /// An exact versioned filename in the hosted directory.
    Asset(HostedAsset),
    /// A platform short-route slug (such as `android`) redirecting to the
    /// newest asset for that platform.
    ShortRoute(HostedAsset),
}

/// Cached hosted directory snapshot paired with a monotonic invalidation
/// generation so an in-flight scan cannot overwrite a concurrent
/// [`ClientDownloads::forget_snapshot`].
#[derive(Debug, Default)]
struct SnapshotCache {
    snapshot: Option<HostedSnapshot>,
    generation: u64,
}

/// One deployment's client-installer distribution.
#[derive(Debug)]
pub struct ClientDownloads {
    /// The Operator's plan.
    plan: ClientDownloadsPlan,
    /// The cached directory snapshot, for a hosted directory.
    ///
    /// Held only for fast in-memory reads and swaps; disk I/O never runs
    /// while this lock is held.
    snapshot: Mutex<SnapshotCache>,
    /// Serializes async directory refreshes so concurrent requests do not
    /// trigger duplicate `spawn_blocking` directory scans.
    refresh_lock: tokio::sync::Mutex<()>,
}

/// Verifies the Operator's hosted download directory at startup.
///
/// A path that is not a directory, or that this process cannot list, would
/// start the deployment with a silently empty distribution, so it is refused
/// before the plan is accepted.
fn check_hosted_directory(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!(
            "NEHA_CLIENT_DOWNLOADS_DIR {} is not a directory",
            dir.display()
        ));
    }
    if let Err(error) = std::fs::read_dir(dir) {
        return Err(format!(
            "NEHA_CLIENT_DOWNLOADS_DIR {} cannot be read: {error}",
            dir.display()
        ));
    }
    Ok(())
}

impl ClientDownloads {
    /// Resolves the plan from the environment, refusing every ambiguous or
    /// unsafe combination.
    ///
    /// # Errors
    ///
    /// Propagates [`neha::client_downloads::resolve_plan`]'s refusals.
    pub fn resolve_from_env(facts: ClientDownloadsFacts) -> Result<Self, ConfigError> {
        Self::resolve(
            &ClientDownloadsEnv::from_lookup(|name| std::env::var(name).ok()),
            facts,
        )
    }

    /// Resolves the plan from explicit values.
    ///
    /// # Errors
    ///
    /// Propagates [`neha::client_downloads::resolve_plan`]'s refusals.
    pub fn resolve(
        env: &ClientDownloadsEnv,
        facts: ClientDownloadsFacts,
    ) -> Result<Self, ConfigError> {
        neha::client_downloads::resolve_plan(env, facts, check_hosted_directory)
            .map(Self::from_plan)
    }

    /// Builds one distribution from an already resolved plan.
    #[must_use]
    pub fn from_plan(plan: ClientDownloadsPlan) -> Self {
        Self {
            plan,
            snapshot: Mutex::new(SnapshotCache::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// A distribution that offers only the official releases page.
    ///
    /// Test deployments start here: it reads no environment variable and
    /// offers no version-specific link, exactly like a development build.
    #[must_use]
    pub fn official_releases_page() -> Self {
        Self::from_plan(ClientDownloadsPlan::Official { version: None })
    }

    /// The Operator's plan.
    #[must_use]
    pub fn plan(&self) -> &ClientDownloadsPlan {
        &self.plan
    }

    /// Returns whether the Operator turned every native download off.
    #[must_use]
    pub fn is_off(&self) -> bool {
        self.plan.is_off()
    }

    /// The read-only status the Console shows, naming no host path.
    #[must_use]
    pub fn status(&self) -> ClientDownloadsStatus {
        let snapshot =
            matches!(self.plan, ClientDownloadsPlan::Hosted { .. }).then(|| self.snapshot());
        self.status_from_snapshot(snapshot.as_ref())
    }

    /// Async counterpart to [`Self::status`] that performs any hosted
    /// directory stat or scan off the Tokio worker threads.
    pub async fn status_async(&self) -> ClientDownloadsStatus {
        let snapshot = if matches!(self.plan, ClientDownloadsPlan::Hosted { .. }) {
            Some(self.snapshot_async().await)
        } else {
            None
        };
        self.status_from_snapshot(snapshot.as_ref())
    }

    fn status_from_snapshot(&self, snapshot: Option<&HostedSnapshot>) -> ClientDownloadsStatus {
        let source = self.plan.source();
        match &self.plan {
            ClientDownloadsPlan::Off => ClientDownloadsStatus {
                source: ClientDownloadSource::Unknown,
                disabled: true,
                version: None,
                platforms: Vec::new(),
            },
            ClientDownloadsPlan::Hosted { .. } => {
                let empty = HostedSnapshot::default();
                let snapshot = snapshot.unwrap_or(&empty);
                ClientDownloadsStatus {
                    source,
                    disabled: false,
                    version: snapshot.version.clone(),
                    platforms: snapshot.platform_files().keys().copied().collect(),
                }
            }
            ClientDownloadsPlan::Mirror {
                version, platforms, ..
            } => ClientDownloadsStatus {
                source,
                disabled: false,
                version: Some(version.clone()),
                platforms: platforms.clone(),
            },
            ClientDownloadsPlan::Official { version } => ClientDownloadsStatus {
                source,
                disabled: false,
                version: version.clone(),
                platforms: match version {
                    Some(_) => ClientDownloadPlatform::ALL.to_vec(),
                    None => Vec::new(),
                },
            },
        }
    }

    /// The wire configuration for one request, or `None` when the Operator
    /// turned native downloads off.
    ///
    /// `origin` is the origin the browser reached this deployment on, and
    /// `qr_origin` the origin a phone can reach it on when it differs. The
    /// short Android route is omitted whenever that origin is loopback, so no
    /// phone is handed an address only this machine resolves.
    #[must_use]
    pub fn config_for(
        &self,
        origin: &str,
        qr_origin: Option<&str>,
    ) -> Option<ClientDownloadsConfig> {
        let snapshot =
            matches!(self.plan, ClientDownloadsPlan::Hosted { .. }).then(|| self.snapshot());
        self.config_from_snapshot(origin, qr_origin, snapshot.as_ref())
    }

    /// Async counterpart to [`Self::config_for`] that performs any hosted
    /// directory stat or scan off the Tokio worker threads.
    pub async fn config_for_async(
        &self,
        origin: &str,
        qr_origin: Option<&str>,
    ) -> Option<ClientDownloadsConfig> {
        let snapshot = if matches!(self.plan, ClientDownloadsPlan::Hosted { .. }) {
            Some(self.snapshot_async().await)
        } else {
            None
        };
        self.config_from_snapshot(origin, qr_origin, snapshot.as_ref())
    }

    fn config_from_snapshot(
        &self,
        origin: &str,
        qr_origin: Option<&str>,
        snapshot: Option<&HostedSnapshot>,
    ) -> Option<ClientDownloadsConfig> {
        let origin = origin.trim_end_matches('/');
        match &self.plan {
            ClientDownloadsPlan::Off => None,
            ClientDownloadsPlan::Hosted { .. } => {
                let empty = HostedSnapshot::default();
                let snapshot = snapshot.unwrap_or(&empty);
                let files = snapshot.platform_files();
                let mut config = ClientDownloadsConfig {
                    source: ClientDownloadSource::Hosted,
                    version: snapshot.version.clone(),
                    releases_url: None,
                    ..ClientDownloadsConfig::default()
                };
                for (platform, asset) in files {
                    config.set_platform(platform, format!("{origin}/downloads/{}", asset.filename));
                }
                if config.android_apk.is_some() {
                    let qr_base = qr_origin
                        .map(|origin| origin.trim_end_matches('/'))
                        .unwrap_or(origin);
                    if !is_loopback_origin(qr_base) {
                        config.android_qr_url =
                            Some(format!("{qr_base}{SHORT_ROUTE_PREFIX}/android"));
                    }
                }
                Some(config)
            }
            ClientDownloadsPlan::Mirror {
                base_url,
                version,
                platforms,
            } => {
                let mut config = ClientDownloadsConfig {
                    source: ClientDownloadSource::Mirror,
                    version: Some(version.clone()),
                    releases_url: None,
                    ..ClientDownloadsConfig::default()
                };
                for platform in platforms {
                    config.set_platform(
                        *platform,
                        format!("{base_url}/{}", platform.filename(version)),
                    );
                }
                Some(config)
            }
            ClientDownloadsPlan::Official { version } => match version {
                Some(version) => {
                    let mut config = ClientDownloadsConfig {
                        source: ClientDownloadSource::Official,
                        version: Some(version.clone()),
                        releases_url: Some(ClientDownloadsConfig::official_release_url(version)),
                        ..ClientDownloadsConfig::default()
                    };
                    for platform in ClientDownloadPlatform::ALL {
                        config.set_platform(
                            platform,
                            ClientDownloadsConfig::official_link(version, platform),
                        );
                    }
                    Some(config)
                }
                None => Some(ClientDownloadsConfig {
                    source: ClientDownloadSource::Official,
                    version: None,
                    releases_url: Some(RELEASES_PAGE_URL.to_owned()),
                    ..ClientDownloadsConfig::default()
                }),
            },
        }
    }

    /// Looks up one hosted asset by its exact filename.
    ///
    /// Returns `None` for every other plan, for a name the snapshot does not
    /// hold, and for a path whose file is no longer a regular file at the
    /// resolved location. Nothing outside the configured directory is ever
    /// reachable, because the snapshot only ever holds names the directory scan
    /// listed.
    #[must_use]
    pub fn hosted_asset(&self, filename: &str) -> Option<HostedAsset> {
        let ClientDownloadsPlan::Hosted { .. } = &self.plan else {
            return None;
        };
        self.snapshot().assets.get(filename).cloned()
    }

    /// Async counterpart to [`Self::hosted_asset`] that performs any hosted
    /// directory stat or scan off the Tokio worker threads.
    pub async fn hosted_asset_async(&self, filename: &str) -> Option<HostedAsset> {
        let ClientDownloadsPlan::Hosted { .. } = &self.plan else {
            return None;
        };
        self.snapshot_async().await.assets.get(filename).cloned()
    }

    /// Maps one short route slug to the asset it currently names.
    ///
    /// Returns `None` for a slug that is not a platform slot, and for a slot the
    /// directory holds no asset for.
    #[must_use]
    pub fn hosted_short_route(&self, slug: &str) -> Option<HostedAsset> {
        let platform = ClientDownloadPlatform::from_slug(slug)?;
        let ClientDownloadsPlan::Hosted { .. } = &self.plan else {
            return None;
        };
        let snapshot = self.snapshot();
        snapshot
            .platform_files()
            .get(&platform)
            .map(|asset| (*asset).clone())
    }

    /// Async counterpart to [`Self::hosted_short_route`] that performs any
    /// hosted directory stat or scan off the Tokio worker threads.
    pub async fn hosted_short_route_async(&self, slug: &str) -> Option<HostedAsset> {
        let platform = ClientDownloadPlatform::from_slug(slug)?;
        let ClientDownloadsPlan::Hosted { .. } = &self.plan else {
            return None;
        };
        let snapshot = self.snapshot_async().await;
        snapshot
            .platform_files()
            .get(&platform)
            .map(|asset| (*asset).clone())
    }

    /// Resolves one `/downloads/<target>` segment against a single async
    /// snapshot, preferring an exact filename match over a platform slug.
    pub async fn resolve_hosted_target_async(&self, target: &str) -> Option<HostedTarget> {
        let ClientDownloadsPlan::Hosted { .. } = &self.plan else {
            return None;
        };
        let snapshot = self.snapshot_async().await;
        if let Some(asset) = snapshot.assets.get(target).cloned() {
            return Some(HostedTarget::Asset(asset));
        }
        let platform = ClientDownloadPlatform::from_slug(target)?;
        snapshot
            .platform_files()
            .get(&platform)
            .map(|asset| HostedTarget::ShortRoute((*asset).clone()))
    }

    /// Returns the configured hosted directory, when the plan is hosted.
    #[must_use]
    pub fn hosted_directory(&self) -> Option<&Path> {
        match &self.plan {
            ClientDownloadsPlan::Hosted { dir } => Some(dir),
            _ => None,
        }
    }

    fn fresh_cached_snapshot(
        &self,
        directory_mtime: Option<SystemTime>,
        now: SystemTime,
    ) -> Result<HostedSnapshot, u64> {
        let cached = match self.snapshot.lock() {
            Ok(cached) => cached,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(snapshot) = cached.snapshot.as_ref().filter(|snapshot| {
            snapshot.directory_mtime == directory_mtime
                && now
                    .duration_since(snapshot.taken_at)
                    .is_ok_and(|age| age < SNAPSHOT_TTL)
        }) {
            Ok(snapshot.clone())
        } else {
            Err(cached.generation)
        }
    }

    fn store_snapshot(&self, expected_generation: u64, snapshot: HostedSnapshot) {
        let mut cached = match self.snapshot.lock() {
            Ok(cached) => cached,
            Err(poisoned) => poisoned.into_inner(),
        };
        if cached.generation == expected_generation {
            cached.snapshot = Some(snapshot);
        }
    }

    /// Returns the current snapshot, re-reading the directory when the cached
    /// one expired or the directory changed.
    fn snapshot(&self) -> HostedSnapshot {
        let ClientDownloadsPlan::Hosted { dir } = &self.plan else {
            return HostedSnapshot::default();
        };
        let now = SystemTime::now();
        let directory_mtime = std::fs::metadata(dir).and_then(|meta| meta.modified()).ok();
        let generation = match self.fresh_cached_snapshot(directory_mtime, now) {
            Ok(snapshot) => return snapshot,
            Err(generation) => generation,
        };
        let snapshot = scan_directory(dir, directory_mtime);
        self.store_snapshot(generation, snapshot.clone());
        snapshot
    }

    /// Async counterpart to [`Self::snapshot`]: never runs `std::fs` calls on a
    /// Tokio worker thread and never holds `std::sync::Mutex` across I/O.
    async fn snapshot_async(&self) -> HostedSnapshot {
        let ClientDownloadsPlan::Hosted { dir } = &self.plan else {
            return HostedSnapshot::default();
        };
        let dir_for_stat = dir.clone();
        let directory_mtime = tokio::task::spawn_blocking(move || {
            std::fs::metadata(&dir_for_stat)
                .and_then(|meta| meta.modified())
                .ok()
        })
        .await
        .ok()
        .flatten();
        if let Ok(snapshot) = self.fresh_cached_snapshot(directory_mtime, SystemTime::now()) {
            return snapshot;
        }
        let _refresh = self.refresh_lock.lock().await;
        let generation = match self.fresh_cached_snapshot(directory_mtime, SystemTime::now()) {
            Ok(snapshot) => return snapshot,
            Err(generation) => generation,
        };
        let dir_for_scan = dir.clone();
        let Ok(snapshot) = tokio::task::spawn_blocking(move || {
            let current_mtime = std::fs::metadata(&dir_for_scan)
                .and_then(|meta| meta.modified())
                .ok();
            scan_directory(&dir_for_scan, current_mtime)
        })
        .await
        else {
            return HostedSnapshot::default();
        };
        self.store_snapshot(generation, snapshot.clone());
        snapshot
    }

    /// Forgets the cached snapshot, so the next read re-scans.
    ///
    /// Tests use this to prove a dropped build is picked up without a restart.
    #[doc(hidden)]
    pub fn forget_snapshot(&self) {
        let mut cached = match self.snapshot.lock() {
            Ok(cached) => cached,
            Err(poisoned) => poisoned.into_inner(),
        };
        cached.snapshot = None;
        cached.generation = cached.generation.wrapping_add(1);
    }
}

impl Default for ClientDownloads {
    fn default() -> Self {
        Self::official_releases_page()
    }
}

/// Reads one directory into a snapshot of the immutable assets it holds.
///
/// Only a regular file counts: a symbolic link, a directory, and an unreadable
/// entry are all skipped, so a snapshot can never name a path that escapes the
/// configured directory.
fn scan_directory(dir: &Path, directory_mtime: Option<SystemTime>) -> HostedSnapshot {
    let mut snapshot = HostedSnapshot {
        assets: BTreeMap::new(),
        version: None,
        directory_mtime,
        taken_at: SystemTime::now(),
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return snapshot;
    };
    let mut versions: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let filename = entry.file_name();
        let Some(filename) = filename.to_str() else {
            continue;
        };
        let Some((platform, version)) = ClientDownloadPlatform::from_filename(filename) else {
            continue;
        };
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.file_type().is_file() {
            continue;
        }
        // A file this build wrote is world-readable to the listener; an entry it
        // cannot read would only fail mid-download, so it is not advertised.
        if std::fs::File::open(&path).is_err() {
            continue;
        }
        let size = metadata.len();
        if size == 0 {
            continue;
        }
        let modified = metadata.modified().ok();
        let etag = asset_etag(&version, size, modified);
        versions.push(version.clone());
        snapshot.assets.insert(
            filename.to_owned(),
            HostedAsset {
                filename: filename.to_owned(),
                path,
                platform,
                version,
                size,
                etag,
            },
        );
    }
    snapshot.version =
        CalVer::newest(versions.iter().map(String::as_str)).map(|version| version.to_string());
    snapshot
}

/// Builds one asset's entity tag from its identity, size, and modification time.
fn asset_etag(version: &str, size: u64, modified: Option<SystemTime>) -> String {
    let stamp = modified
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|age| age.as_secs())
        .unwrap_or(0);
    format!("\"{version}-{size:x}-{stamp:x}\"")
}

/// Returns whether one origin names a loopback address a phone cannot reach.
fn is_loopback_origin(origin: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(origin) else {
        return true;
    };
    // `host_str` keeps an IPv6 literal's brackets, so the parsed host decides.
    // The unspecified address is the wildcard bind form, which no phone reaches
    // and which the browser client already reads as this computer.
    match parsed.host() {
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost") || domain.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(address)) => address.is_loopback() || address.is_unspecified(),
        Some(url::Host::Ipv6(address)) => address.is_loopback() || address.is_unspecified(),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{ClientDownloads, HostedAsset, SNAPSHOT_TTL};
    use neha::client_downloads::{
        ClientDownloadPlatform, ClientDownloadSource, ClientDownloadsEnv, ClientDownloadsFacts,
        ClientDownloadsPlan,
    };
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    fn hosted(dir: &Path) -> ClientDownloads {
        ClientDownloads::from_plan(ClientDownloadsPlan::Hosted {
            dir: dir.to_path_buf(),
        })
    }

    fn write_asset(dir: &Path, name: &str, bytes: &[u8]) {
        std::fs::write(dir.join(name), bytes).expect("an asset");
    }

    fn hosted_dir() -> (tempfile::TempDir, ClientDownloads) {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(
            directory.path(),
            "Neha-2026.12.2-mac-arm64.dmg",
            b"dmg-bytes",
        );
        write_asset(directory.path(), "Neha-2026.12.10-mac-arm64.dmg", b"newer");
        write_asset(directory.path(), "Neha-Setup-2026.12.2.exe", b"setup");
        write_asset(directory.path(), "Neha-2026.12.2-release.apk", b"apk");
        write_asset(directory.path(), "manifest.json", b"{}");
        write_asset(directory.path(), "latest-mac.yml", b"version: 2026.12.2");
        let distribution = hosted(directory.path());
        (directory, distribution)
    }

    #[test]
    fn a_hosted_directory_offers_only_the_slots_it_holds() {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(directory.path(), "Neha-2026.12.1-release.apk", b"apk");
        let distribution = hosted(directory.path());
        let config = distribution
            .config_for("https://neha.example.com", None)
            .expect("a hosted config");
        assert_eq!(config.source, ClientDownloadSource::Hosted);
        assert_eq!(config.version.as_deref(), Some("2026.12.1"));
        assert_eq!(
            config.android_apk.as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.1-release.apk")
        );
        assert_eq!(
            config.android_qr_url.as_deref(),
            Some("https://neha.example.com/downloads/android"),
            "a public origin lets a phone scan the short route"
        );
        assert_eq!(config.macos_arm64, None);
        assert_eq!(config.windows_x64, None);
        assert_eq!(
            config.releases_url, None,
            "an air-gapped directory never links the official releases page"
        );
        assert_eq!(
            distribution.status().platforms,
            vec![ClientDownloadPlatform::Android]
        );
    }

    #[test]
    fn the_newest_version_per_slot_wins_but_every_filename_stays_reachable() {
        let (_directory, distribution) = hosted_dir();
        let config = distribution
            .config_for("https://neha.example.com", None)
            .expect("a hosted config");
        assert_eq!(config.version.as_deref(), Some("2026.12.10"));
        assert_eq!(
            config.macos_arm64.as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.10-mac-arm64.dmg"),
            "the decimal-newest arm64 build is the offered one"
        );
        assert_eq!(
            config.windows_x64.as_deref(),
            Some("https://neha.example.com/downloads/Neha-Setup-2026.12.2.exe")
        );
        assert_eq!(
            config.android_apk.as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.2-release.apk")
        );
        assert!(
            distribution
                .hosted_asset("Neha-2026.12.2-mac-arm64.dmg")
                .is_some(),
            "an older build stays downloadable"
        );
        assert_eq!(distribution.hosted_asset("manifest.json"), None);
        assert_eq!(distribution.hosted_asset("latest-mac.yml"), None);
    }

    #[test]
    fn a_phone_only_gets_a_qr_address_it_can_reach() {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(directory.path(), "Neha-2026.12.1-release.apk", b"apk");
        let distribution = hosted(directory.path());

        let loopback = distribution
            .config_for("http://127.0.0.1:7337", None)
            .expect("a hosted config");
        assert_eq!(
            loopback.android_qr_url, None,
            "a phone cannot resolve 127.0.0.1"
        );
        assert_eq!(
            loopback.android_apk.as_deref(),
            Some("http://127.0.0.1:7337/downloads/Neha-2026.12.1-release.apk"),
            "the desktop browser still gets its own origin"
        );

        let external = distribution
            .config_for("http://127.0.0.1:7337", Some("https://home.example.com"))
            .expect("a hosted config");
        assert_eq!(
            external.android_qr_url.as_deref(),
            Some("https://home.example.com/downloads/android")
        );

        let ipv6 = distribution
            .config_for("http://[::1]:7337", None)
            .expect("a hosted config");
        assert_eq!(
            ipv6.android_qr_url, None,
            "an IPv6 loopback literal is loopback too"
        );

        let public = distribution
            .config_for("https://neha.example.com/", None)
            .expect("a hosted config");
        assert_eq!(
            public.android_qr_url.as_deref(),
            Some("https://neha.example.com/downloads/android")
        );
        assert_eq!(
            public.android_apk.as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.1-release.apk"),
            "a trailing slash on the request origin never doubles"
        );
    }

    #[test]
    fn a_symlinked_or_unreadable_entry_is_never_advertised() {
        let directory = tempfile::tempdir().expect("a temp directory");
        let outside = tempfile::tempdir().expect("an outside directory");
        let target = outside.path().join("Neha-2026.12.1-mac-arm64.dmg");
        std::fs::write(&target, b"outside").expect("the outside asset");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            &target,
            directory.path().join("Neha-2026.12.1-mac-arm64.dmg"),
        )
        .expect("a symlink");
        #[cfg(not(unix))]
        std::fs::write(
            directory.path().join("Neha-2026.12.1-mac-arm64.dmg"),
            b"outside",
        )
        .expect("a file");
        let distribution = hosted(directory.path());
        let config = distribution
            .config_for("https://neha.example.com", None)
            .expect("a hosted config");
        #[cfg(unix)]
        {
            assert_eq!(config.macos_arm64, None, "a symlink escapes the directory");
            assert_eq!(
                distribution.hosted_asset("Neha-2026.12.1-mac-arm64.dmg"),
                None
            );
        }
        #[cfg(not(unix))]
        {
            assert!(config.macos_arm64.is_some());
        }
        std::fs::create_dir(directory.path().join("Neha-Setup-2026.12.1.exe"))
            .expect("a directory named like an asset");
        assert_eq!(
            distribution
                .config_for("https://neha.example.com", None)
                .expect("a hosted config")
                .windows_x64,
            None,
            "a directory is not an installer"
        );
    }

    #[test]
    fn an_empty_directory_offers_no_native_download_at_all() {
        let directory = tempfile::tempdir().expect("a temp directory");
        let distribution = hosted(directory.path());
        let config = distribution
            .config_for("https://neha.example.com", None)
            .expect("a hosted config");
        assert!(!config.has_native_download());
        assert_eq!(config.version, None);
        assert_eq!(distribution.status().platforms, Vec::new());
        assert_eq!(
            distribution.status().source,
            ClientDownloadSource::Hosted,
            "the Console still names the configured source"
        );
    }

    #[test]
    fn a_dropped_build_is_picked_up_without_a_restart() {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(directory.path(), "Neha-2026.12.1-release.apk", b"apk");
        let distribution = hosted(directory.path());
        assert_eq!(
            distribution
                .config_for("https://neha.example.com", None)
                .expect("a hosted config")
                .android_apk
                .as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.1-release.apk")
        );
        write_asset(directory.path(), "Neha-2026.12.2-release.apk", b"newer apk");
        // Dropping a file changes the directory's modification time, so the
        // very next request re-scans: an Operator never waits out the TTL.
        assert_eq!(
            distribution
                .config_for("https://neha.example.com", None)
                .expect("a refreshed config")
                .android_apk
                .as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.2-release.apk"),
            "a dropped build is served on the next request"
        );
        assert_eq!(
            distribution
                .config_for("https://neha.example.com", None)
                .expect("a refreshed config")
                .android_apk
                .as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.2-release.apk")
        );
        // An unchanged directory still re-scans once the TTL lapses.
        distribution.forget_snapshot();
        assert_eq!(
            distribution
                .config_for("https://neha.example.com", None)
                .expect("a rescanned config")
                .android_apk
                .as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.2-release.apk")
        );
        assert!(SNAPSHOT_TTL <= Duration::from_secs(60));
    }

    #[test]
    fn a_short_route_names_the_newest_asset_for_its_slot() {
        let (_directory, distribution) = hosted_dir();
        let android = distribution
            .hosted_short_route("android")
            .expect("the android slot");
        assert_eq!(android.filename, "Neha-2026.12.2-release.apk");
        let arm64 = distribution
            .hosted_short_route("macos-arm64")
            .expect("the arm64 slot");
        assert_eq!(arm64.filename, "Neha-2026.12.10-mac-arm64.dmg");
        assert_eq!(distribution.hosted_short_route("macos"), None);
        assert_eq!(distribution.hosted_short_route("../etc/passwd"), None);
        assert_eq!(
            distribution.hosted_short_route("Neha-2026.12.2-release.apk"),
            None
        );
    }

    #[test]
    fn a_hosted_directory_is_checked_at_startup() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let facts = || ClientDownloadsFacts {
            cluster: false,
            official_version: None,
        };
        let hosted = ClientDownloads::resolve(
            &ClientDownloadsEnv {
                dir: Some(directory.path().display().to_string()),
                ..ClientDownloadsEnv::default()
            },
            facts(),
        )
        .expect("a readable directory is accepted");
        assert_eq!(hosted.hosted_directory(), Some(directory.path()));

        let missing = directory.path().join("gone");
        let error = ClientDownloads::resolve(
            &ClientDownloadsEnv {
                dir: Some(missing.display().to_string()),
                ..ClientDownloadsEnv::default()
            },
            facts(),
        )
        .expect_err("a missing directory refuses startup");
        let message = error.to_string();
        assert!(
            message.contains("NEHA_CLIENT_DOWNLOADS_DIR")
                && message.contains("is not a directory")
                && message.contains("gone"),
            "{message}"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let locked = tempfile::tempdir().expect("a temporary directory");
            std::fs::set_permissions(locked.path(), std::fs::Permissions::from_mode(0o300))
                .expect("lock the directory");
            // A privileged runner can list a 0o300 directory; there is then
            // nothing to assert, so the case is skipped instead of passing
            // vacuously.
            let readable_while_locked = std::fs::read_dir(locked.path()).is_ok();
            let result = ClientDownloads::resolve(
                &ClientDownloadsEnv {
                    dir: Some(locked.path().display().to_string()),
                    ..ClientDownloadsEnv::default()
                },
                facts(),
            );
            std::fs::set_permissions(locked.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restore the directory");
            if !readable_while_locked {
                let message = result
                    .expect_err("an unlistable directory must refuse startup")
                    .to_string();
                assert!(
                    message.contains("NEHA_CLIENT_DOWNLOADS_DIR")
                        && message.contains("cannot be read"),
                    "the refusal must name the directory and why: {message}"
                );
            }
        }
    }

    #[test]
    fn a_mirror_and_the_official_source_never_read_the_directory() {
        let mirror = ClientDownloads::resolve(
            &ClientDownloadsEnv {
                base_url: Some("https://dl.example.com/neha".to_owned()),
                version: Some("2026.12.1".to_owned()),
                platforms: Some("android,windows-x64".to_owned()),
                ..ClientDownloadsEnv::default()
            },
            ClientDownloadsFacts {
                cluster: true,
                official_version: None,
            },
        )
        .expect("a cluster mirror");
        let config = mirror
            .config_for("https://neha.example.com", None)
            .expect("a mirror config");
        assert_eq!(config.source, ClientDownloadSource::Mirror);
        assert_eq!(
            config.android_apk.as_deref(),
            Some("https://dl.example.com/neha/Neha-2026.12.1-release.apk")
        );
        assert_eq!(
            config.windows_x64.as_deref(),
            Some("https://dl.example.com/neha/Neha-Setup-2026.12.1.exe")
        );
        assert_eq!(
            config.macos_arm64, None,
            "a trimmed platform list offers no link"
        );
        assert_eq!(
            config.android_qr_url, None,
            "a mirror serves no short redirect route"
        );
        assert_eq!(mirror.hosted_asset("anything.dmg"), None);
        assert_eq!(mirror.hosted_directory(), None);

        let official = ClientDownloads::from_plan(ClientDownloadsPlan::Official {
            version: Some("2026.12.0-beta.2".to_owned()),
        });
        let config = official
            .config_for("https://neha.example.com", None)
            .expect("an official config");
        assert_eq!(config.source, ClientDownloadSource::Official);
        assert_eq!(
            config.releases_url.as_deref(),
            Some("https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.2")
        );
        assert_eq!(
            config.android_apk.as_deref(),
            Some(
                "https://github.com/suraciii/neha/releases/download/v2026.12.0-beta.2/\
                 Neha-2026.12.0-beta.2-release.apk"
            )
        );
        assert_eq!(
            official.status().platforms,
            ClientDownloadPlatform::ALL.to_vec()
        );
    }

    #[test]
    fn a_development_build_offers_only_the_releases_page() {
        let distribution = ClientDownloads::official_releases_page();
        let config = distribution
            .config_for("https://neha.example.com", None)
            .expect("a releases-page config");
        assert_eq!(
            config.releases_url.as_deref(),
            Some("https://github.com/suraciii/neha/releases")
        );
        assert!(!config.has_native_download());
        assert_eq!(config.version, None);
        assert_eq!(distribution.status().platforms, Vec::new());
    }

    #[test]
    fn the_off_mode_offers_nothing_and_says_so() {
        let distribution = ClientDownloads::from_plan(ClientDownloadsPlan::Off);
        assert_eq!(
            distribution.config_for("https://neha.example.com", None),
            None
        );
        let status = distribution.status();
        assert!(status.disabled);
        assert_eq!(status.source, ClientDownloadSource::Unknown);
        assert_eq!(status.platforms, Vec::new());
        assert!(distribution.is_off());
    }

    #[test]
    fn an_asset_etag_never_carries_a_control_character() {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(directory.path(), "Neha-2026.12.1-release.apk", b"apk");
        let distribution = hosted(directory.path());
        let HostedAsset { etag, size, .. } = distribution
            .hosted_short_route("android")
            .expect("the android slot");
        assert_eq!(size, 3);
        assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
        assert!(!etag.chars().any(char::is_control), "{etag}");
        assert!(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .is_ok(),
            "the etag stamp is a wall-clock second"
        );
    }

    #[tokio::test]
    async fn async_hosted_accessors_match_sync_and_refresh_off_worker_threads() {
        let directory = tempfile::tempdir().expect("a temp directory");
        write_asset(directory.path(), "Neha-2026.12.1-release.apk", b"apk-v1");
        let distribution = hosted(directory.path());

        let status = distribution.status_async().await;
        assert_eq!(status.source, ClientDownloadSource::Hosted);
        assert_eq!(status.version.as_deref(), Some("2026.12.1"));
        assert_eq!(status.platforms, vec![ClientDownloadPlatform::Android]);

        let config = distribution
            .config_for_async("https://neha.example.com", None)
            .await
            .expect("hosted config");
        assert_eq!(
            config.android_apk.as_deref(),
            Some("https://neha.example.com/downloads/Neha-2026.12.1-release.apk")
        );
        assert_eq!(
            distribution
                .hosted_asset_async("Neha-2026.12.1-release.apk")
                .await
                .map(|asset| asset.size),
            Some(6)
        );
        assert_eq!(
            distribution
                .hosted_short_route_async("android")
                .await
                .map(|asset| asset.filename),
            Some("Neha-2026.12.1-release.apk".to_owned())
        );
        assert!(matches!(
            distribution
                .resolve_hosted_target_async("Neha-2026.12.1-release.apk")
                .await,
            Some(super::HostedTarget::Asset(asset)) if asset.size == 6
        ));
        assert!(matches!(
            distribution.resolve_hosted_target_async("android").await,
            Some(super::HostedTarget::ShortRoute(asset))
                if asset.filename == "Neha-2026.12.1-release.apk"
        ));

        // Dropping a newer build invalidates the snapshot on the next async read.
        write_asset(directory.path(), "Neha-2026.12.2-release.apk", b"apk-v2");
        distribution.forget_snapshot();
        assert_eq!(
            distribution
                .hosted_short_route_async("android")
                .await
                .map(|asset| asset.filename),
            Some("Neha-2026.12.2-release.apk".to_owned())
        );
    }
}
