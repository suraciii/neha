//! The Pod-local artifact cache.
//!
//! Every artifact is written once, hashed while it streams in, checked
//! against the digest its signed manifest names, and only then renamed into
//! place. A request that finds it streams the verified bytes; a request that
//! does not finds a single flight that fills it, so a thousand Computers
//! polling for one package cost one upstream download. The whole directory
//! stays under one hard byte limit and evicts the least recently used
//! artifact first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use neha::id::Id;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

/// The default hard limit of the whole cache: 1 GiB.
pub(crate) const DEFAULT_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
/// How much one read step buffers while an artifact streams in.
const CHUNK_BYTES: usize = 64 * 1024;

/// One artifact's place in the cache.
///
/// The key names the artifact and the release it belongs to, so a re-signed
/// manifest or a new build never reuses an older package's bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct CacheKey(pub(crate) String);

/// A cached artifact whose bytes were verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedArtifact {
    /// The lowercase hexadecimal SHA-256 of the bytes on disk.
    pub(crate) sha256: String,
    /// The size of the bytes on disk.
    pub(crate) size: u64,
    /// The file name the download response carries.
    pub(crate) filename: String,
    /// The verified bytes on local disk.
    pub(crate) path: PathBuf,
}

/// What the signed manifest says the bytes must be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Expected {
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

/// A fill failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CacheError {
    /// The stream grew past its cap before it ended.
    #[error("the artifact exceeds the {limit}-byte cap")]
    TooLarge { limit: u64 },
    /// The bytes differ from what the manifest names.
    #[error("the artifact does not match its manifest entry")]
    Mismatch,
    /// The local disk failed.
    #[error("the artifact cache failed: {0}")]
    Io(#[from] std::io::Error),
}

/// The sidecar that records what a data file holds.
#[derive(Serialize, Deserialize)]
struct Sidecar {
    key: String,
    sha256: String,
    size: u64,
    filename: String,
}

struct Entry {
    artifact: CachedArtifact,
    last_used: Instant,
}

/// One in-progress fill; every waiter reads the same outcome.
pub(crate) struct Flight {
    /// `None` while the fill runs, then `Some` of its outcome; the inner
    /// `None` is a failed fill.
    outcome: tokio::sync::watch::Sender<Option<Option<CachedArtifact>>>,
}

/// What a cache lookup found.
pub(crate) enum Lookup {
    /// Verified bytes are on disk.
    Hit(CachedArtifact),
    /// Another request already started the fill for this key.
    Pending,
    /// A recent fill failed and its cooldown has not passed.
    Failed(String),
    /// This request must start the fill and report it with
    /// [`ArtifactCache::finish`].
    Start(Arc<Flight>),
}

#[derive(Default)]
struct State {
    entries: HashMap<CacheKey, Entry>,
    total: u64,
    inflight: HashMap<CacheKey, Arc<Flight>>,
    failed: HashMap<CacheKey, (Instant, String)>,
}

/// The verified-artifact cache on Pod-local disk.
pub(crate) struct ArtifactCache {
    root: PathBuf,
    limit: u64,
    /// How long a failed fill is remembered so a dead upstream is not
    /// hammered by every poll.
    failure_cooldown: Duration,
    state: Mutex<State>,
}

impl ArtifactCache {
    /// Opens the cache under `root`, rebuilding its index from the sidecars
    /// a previous start left and discarding anything incomplete.
    pub(crate) fn open(root: PathBuf, limit: u64) -> Result<Self, CacheError> {
        std::fs::create_dir_all(&root)?;
        let mut state = State::default();
        let now = Instant::now();
        let wall_now = std::time::SystemTime::now();
        let mut surviving_bins = std::collections::HashSet::new();
        let mut candidate_bins = Vec::new();
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with(".incoming-") {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if let Some(stem) = name.strip_suffix(".json") {
                let data_name = format!("{stem}.bin");
                let data = root.join(&data_name);
                match load_entry(&path, &data, wall_now, now) {
                    Some((key, entry)) => {
                        surviving_bins.insert(data_name);
                        state.total = state.total.saturating_add(entry.artifact.size);
                        state.entries.insert(key, entry);
                    }
                    None => {
                        let _ = std::fs::remove_file(&path);
                        let _ = std::fs::remove_file(&data);
                    }
                }
            } else if name.ends_with(".bin") {
                candidate_bins.push((name.to_owned(), path));
            }
        }
        // Only remove `.bin` files whose verified `.json` sidecar did not
        // survive pass 1, regardless of `read_dir` iteration order.
        for (name, path) in candidate_bins {
            if !surviving_bins.contains(&name) {
                let _ = std::fs::remove_file(&path);
            }
        }
        evict(&mut state, limit, None);
        Ok(Self {
            root,
            limit,
            failure_cooldown: Duration::from_secs(30),
            state: Mutex::new(state),
        })
    }

    /// Looks one key up, registering a single flight when it is absent.
    pub(crate) async fn lookup(&self, key: &CacheKey) -> Lookup {
        let mut state = self.state.lock().await;
        if let Some(entry) = state.entries.get_mut(key) {
            entry.last_used = Instant::now();
            return Lookup::Hit(entry.artifact.clone());
        }
        if state.inflight.contains_key(key) {
            return Lookup::Pending;
        }
        if let Some((failed_at, reason)) = state.failed.get(key)
            && failed_at.elapsed() < self.failure_cooldown
        {
            return Lookup::Failed(reason.clone());
        }
        let (outcome, _) = tokio::sync::watch::channel(None);
        let flight = Arc::new(Flight { outcome });
        state.inflight.insert(key.clone(), Arc::clone(&flight));
        Lookup::Start(flight)
    }

    /// Evicts any cached entry backed by `path` when the file is missing on
    /// disk, so the next request refills cleanly instead of repeating 503.
    ///
    /// If a concurrent refill already replaced `path` on disk before this
    /// acquires the state lock, leave the fresh entry intact.
    pub(crate) async fn invalidate_path(&self, path: &Path) {
        let mut state = self.state.lock().await;
        if tokio::fs::try_exists(path).await.unwrap_or(false) {
            return;
        }
        let victim = state
            .entries
            .iter()
            .find(|(_, entry)| entry.artifact.path == path)
            .map(|(key, _)| key.clone());
        if let Some(key) = victim
            && let Some(entry) = state.entries.remove(&key)
        {
            state.total = state.total.saturating_sub(entry.artifact.size);
            let _ = std::fs::remove_file(&entry.artifact.path);
            let _ = std::fs::remove_file(entry.artifact.path.with_extension("json"));
        }
    }

    /// Returns the cached artifact for `key` without starting anything.
    #[cfg(test)]
    pub(crate) async fn get(&self, key: &CacheKey) -> Option<CachedArtifact> {
        let mut state = self.state.lock().await;
        let entry = state.entries.get_mut(key)?;
        entry.last_used = Instant::now();
        Some(entry.artifact.clone())
    }

    /// A scratch path inside the cache root for a producer that must write
    /// a file before it can be read back through [`Self::store`].
    pub(crate) fn incoming_path(&self) -> PathBuf {
        self.root.join(format!(".incoming-{}", Id::new()))
    }

    /// Streams `reader` into the cache under `key`, hashing as it goes.
    ///
    /// The bytes are checked against `expected` when the manifest names
    /// them, and never exceed `cap`; nothing reaches the cache's final name
    /// until every check passed.
    pub(crate) async fn store<R>(
        &self,
        key: &CacheKey,
        expected: Option<&Expected>,
        filename: &str,
        cap: u64,
        mut reader: R,
    ) -> Result<CachedArtifact, CacheError>
    where
        R: AsyncRead + Unpin,
    {
        let ceiling = expected.map_or(cap, |expected| cap.min(expected.size));
        if ceiling > self.limit {
            return Err(CacheError::TooLarge { limit: self.limit });
        }
        let incoming = self.incoming_path();
        let result = self
            .store_incoming(key, expected, filename, cap, &incoming, &mut reader)
            .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&incoming).await;
        }
        result
    }

    async fn store_incoming<R>(
        &self,
        key: &CacheKey,
        expected: Option<&Expected>,
        filename: &str,
        cap: u64,
        incoming: &Path,
        reader: &mut R,
    ) -> Result<CachedArtifact, CacheError>
    where
        R: AsyncRead + Unpin,
    {
        let mut file = tokio::fs::File::create(incoming).await?;
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut buffer = vec![0_u8; CHUNK_BYTES];
        loop {
            let read = reader.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            size = size.saturating_add(read as u64);
            let ceiling = expected.map_or(cap, |expected| cap.min(expected.size));
            if size > ceiling {
                return Err(CacheError::TooLarge { limit: ceiling });
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read]).await?;
        }
        if size == 0 {
            return Err(CacheError::Mismatch);
        }
        let sha256 = hex(&hasher.finalize());
        if let Some(expected) = expected
            && (sha256 != expected.sha256 || size != expected.size)
        {
            return Err(CacheError::Mismatch);
        }
        file.flush().await?;
        drop(file);

        let sidecar = Sidecar {
            key: key.0.clone(),
            sha256: sha256.clone(),
            size,
            filename: filename.to_owned(),
        };
        let sidecar_incoming = self.incoming_path();
        let data_final = self.data_path(key);
        let sidecar_final = sidecar_path(&data_final);
        tokio::fs::write(
            &sidecar_incoming,
            serde_json::to_vec(&sidecar).map_err(std::io::Error::other)?,
        )
        .await?;
        // The data file lands first: a crash between the two renames leaves
        // a sidecar-less data file, which the next start discards.
        tokio::fs::rename(incoming, &data_final).await?;
        tokio::fs::rename(&sidecar_incoming, &sidecar_final).await?;
        let artifact = CachedArtifact {
            sha256,
            size,
            filename: filename.to_owned(),
            path: data_final,
        };
        let mut state = self.state.lock().await;
        state.failed.remove(key);
        if let Some(old) = state.entries.remove(key) {
            state.total = state.total.saturating_sub(old.artifact.size);
        }
        state.total = state.total.saturating_add(artifact.size);
        let inserted = artifact.clone();
        state.entries.insert(
            key.clone(),
            Entry {
                artifact,
                last_used: Instant::now(),
            },
        );
        evict(&mut state, self.limit, Some(key));
        Ok(inserted)
    }

    /// Ends the fill `flight` started for `key`.
    ///
    /// A failed fill is remembered for a short cooldown so every poll does
    /// not restart a download the upstream just refused.
    pub(crate) async fn finish(
        &self,
        key: &CacheKey,
        flight: Arc<Flight>,
        outcome: Result<CachedArtifact, String>,
    ) {
        let (watch_value, failure_reason) = match outcome {
            Ok(stored) => (Some(stored), None),
            Err(reason) => (None, Some(reason)),
        };
        flight.outcome.send_replace(Some(watch_value));
        let mut state = self.state.lock().await;
        state.inflight.remove(key);
        if let Some(reason) = failure_reason {
            state.failed.insert(key.clone(), (Instant::now(), reason));
        } else {
            state.failed.remove(key);
        }
    }

    /// Waits for a fill another request started.
    #[cfg(test)]
    pub(crate) async fn wait(&self, flight: Arc<Flight>) -> Option<CachedArtifact> {
        let mut receiver = flight.outcome.subscribe();
        match receiver.wait_for(Option::is_some).await {
            Ok(outcome) => (*outcome).clone().flatten(),
            Err(_) => None,
        }
    }

    fn data_path(&self, key: &CacheKey) -> PathBuf {
        self.root.join(format!("{}.bin", key_stem(key)))
    }

    /// The bytes every cached artifact takes together.
    #[cfg(test)]
    pub(crate) async fn total_bytes(&self) -> u64 {
        self.state.lock().await.total
    }
}

/// Loads one sidecar and its data file, or `None` when either is unusable.
fn load_entry(
    sidecar: &Path,
    data: &Path,
    wall_now: std::time::SystemTime,
    now: Instant,
) -> Option<(CacheKey, Entry)> {
    let sidecar: Sidecar = serde_json::from_slice(&std::fs::read(sidecar).ok()?).ok()?;
    if sidecar.sha256.len() != 64 || sidecar.size == 0 || sidecar.key.is_empty() {
        return None;
    }
    let metadata = std::fs::metadata(data).ok()?;
    if !metadata.is_file() || metadata.len() != sidecar.size {
        return None;
    }
    let age = wall_now
        .duration_since(metadata.modified().ok()?)
        .unwrap_or_default();
    Some((
        CacheKey(sidecar.key),
        Entry {
            artifact: CachedArtifact {
                sha256: sidecar.sha256,
                size: sidecar.size,
                filename: sidecar.filename,
                path: data.to_path_buf(),
            },
            last_used: now.checked_sub(age).unwrap_or(now),
        },
    ))
}

/// Evicts least-recently-used entries until the cache fits `limit`.
///
/// `keep` is the entry that was just stored; it is never its own eviction.
fn evict(state: &mut State, limit: u64, keep: Option<&CacheKey>) {
    while state.total > limit {
        let Some(oldest) = state
            .entries
            .iter()
            .filter(|(key, _)| Some(*key) != keep)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(entry) = state.entries.remove(&oldest) {
            state.total = state.total.saturating_sub(entry.artifact.size);
            let _ = std::fs::remove_file(&entry.artifact.path);
            let _ = std::fs::remove_file(sidecar_path(&entry.artifact.path));
        }
    }
}

/// The file stem that holds `key`'s bytes and sidecar.
fn key_stem(key: &CacheKey) -> String {
    hex(&Sha256::digest(key.0.as_bytes()))
}

/// The sidecar path that describes a data file.
fn sidecar_path(data: &Path) -> PathBuf {
    data.with_extension("json")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ArtifactCache, CacheError, CacheKey, Expected, Lookup, Sha256};
    use sha2::Digest as _;

    fn key(name: &str) -> CacheKey {
        CacheKey(name.to_owned())
    }

    #[tokio::test]
    async fn a_stored_artifact_verifies_then_streams_and_a_wrong_digest_never_lands() {
        let root = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::open(root.path().join("cache"), 1024).unwrap();
        let bytes = b"release bytes".to_vec();
        let digest = super::hex(&Sha256::digest(&bytes));
        let expected = Expected {
            sha256: digest.clone(),
            size: bytes.len() as u64,
        };
        let stored = cache
            .store(
                &key("a"),
                Some(&expected),
                "a.tar.gz",
                1024,
                bytes.as_slice(),
            )
            .await
            .unwrap();
        assert_eq!(stored.sha256, digest);
        assert_eq!(tokio::fs::read(&stored.path).await.unwrap(), bytes);
        match cache.lookup(&key("a")).await {
            Lookup::Hit(hit) => assert_eq!(hit, stored),
            _ => panic!("the stored artifact is a hit"),
        }

        let mut wrong = expected.clone();
        wrong.sha256.replace_range(0..2, "00");
        assert!(matches!(
            cache
                .store(&key("b"), Some(&wrong), "b.tar.gz", 1024, bytes.as_slice())
                .await,
            Err(CacheError::Mismatch)
        ));
        assert!(cache.get(&key("b")).await.is_none());
        assert!(
            cache.get(&key("a")).await.is_some(),
            "the earlier entry stays"
        );
        let mut entries = tokio::fs::read_dir(root.path().join("cache"))
            .await
            .unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert!(
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".incoming-"),
                "a rejected fill leaves no scratch file"
            );
        }
        assert!(matches!(
            cache
                .store(&key("c"), None, "c.bin", 4, bytes.as_slice())
                .await,
            Err(CacheError::TooLarge { limit: 4 })
        ));
        assert!(
            matches!(
                cache
                    .store(&key("d"), Some(&expected), "d.bin", 4, bytes.as_slice())
                    .await,
                Err(CacheError::TooLarge { limit: 4 })
            ),
            "the transport cap still applies when the manifest names a larger file"
        );
    }

    #[tokio::test]
    async fn the_index_survives_a_restart_and_drops_what_did_not_verify() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("cache");
        let bytes = vec![7_u8; 4096];
        {
            let cache = ArtifactCache::open(dir.clone(), 1024 * 1024).unwrap();
            cache
                .store(&key("x"), None, "x.bin", 1024 * 1024, bytes.as_slice())
                .await
                .unwrap();
        }
        // A data file without a sidecar is discarded on the next open.
        let orphan = dir.join("orphan.bin");
        std::fs::write(&orphan, [1_u8; 10]).unwrap();
        std::fs::write(dir.join(".incoming-abc"), [1_u8; 10]).unwrap();
        let cache = ArtifactCache::open(dir.clone(), 1024 * 1024).unwrap();
        let hit = cache
            .get(&key("x"))
            .await
            .expect("the verified entry survives");
        assert_eq!(hit.size, 4096);
        assert_eq!(
            std::fs::read(&hit.path).expect("the verified data file must survive open"),
            bytes
        );
        assert!(!orphan.exists());
        assert_eq!(cache.total_bytes().await, 4096);
        // Calling invalidate_path while the file exists on disk leaves a
        // freshly refilled entry intact; removing the file lets invalidate_path
        // drop the stale index entry so the next request refills cleanly.
        cache.invalidate_path(&hit.path).await;
        assert!(cache.get(&key("x")).await.is_some());
        std::fs::remove_file(&hit.path).unwrap();
        cache.invalidate_path(&hit.path).await;
        assert!(cache.get(&key("x")).await.is_none());
        assert_eq!(cache.total_bytes().await, 0);
        // Re-store and confirm a lowered limit evicts on open.
        cache
            .store(&key("x"), None, "x.bin", 1024 * 1024, bytes.as_slice())
            .await
            .unwrap();
        let cache = ArtifactCache::open(dir, 1000).unwrap();
        assert!(cache.get(&key("x")).await.is_none());
        assert_eq!(cache.total_bytes().await, 0);
    }

    #[tokio::test]
    async fn a_failed_fill_surfaces_failed_during_cooldown_instead_of_pending() {
        let root = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::open(root.path().join("cache"), 1024 * 1024).unwrap();
        let k = key("broken");
        let Lookup::Start(flight) = cache.lookup(&k).await else {
            panic!("first lookup starts fill");
        };
        cache
            .finish(&k, flight, Err("digest mismatch".to_owned()))
            .await;
        match cache.lookup(&k).await {
            Lookup::Failed(reason) => assert_eq!(reason, "digest mismatch"),
            Lookup::Hit(_) => panic!("expected Lookup::Failed during cooldown, got Hit"),
            Lookup::Pending => panic!("expected Lookup::Failed during cooldown, got Pending"),
            Lookup::Start(_) => panic!("expected Lookup::Failed during cooldown, got Start"),
        }
    }

    #[tokio::test]
    async fn one_flight_fills_a_key_and_the_cache_stays_under_its_limit() {
        let root = tempfile::tempdir().unwrap();
        let cache = Arc::new(ArtifactCache::open(root.path().join("cache"), 100).unwrap());
        let shared = key("shared");
        let Lookup::Start(flight) = cache.lookup(&shared).await else {
            panic!("the first lookup starts the fill");
        };
        assert!(matches!(cache.lookup(&shared).await, Lookup::Pending));
        let waiters = (0..3)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let flight = Arc::clone(&flight);
                tokio::spawn(async move { cache.wait(flight).await })
            })
            .collect::<Vec<_>>();
        let stored = cache
            .store(&shared, None, "shared.bin", 100, [9_u8; 40].as_slice())
            .await
            .unwrap();
        cache.finish(&shared, flight, Ok(stored.clone())).await;
        for waiter in waiters {
            assert_eq!(waiter.await.unwrap(), Some(stored.clone()));
        }
        assert!(matches!(cache.lookup(&shared).await, Lookup::Hit(_)));

        // A failed fill is remembered for its cooldown instead of restarting.
        let missing = key("missing");
        let Lookup::Start(flight) = cache.lookup(&missing).await else {
            panic!("an unseen key starts a fill");
        };
        let mut waiter = flight.outcome.subscribe();
        cache
            .finish(&missing, flight, Err("upstream refused".to_owned()))
            .await;
        assert!(matches!(
            *waiter.wait_for(Option::is_some).await.unwrap(),
            Some(None)
        ));
        assert!(matches!(
            cache.lookup(&missing).await,
            Lookup::Failed(reason) if reason == "upstream refused"
        ));

        // Forty-byte artifacts under a hundred-byte limit: the oldest leaves.
        for name in ["second", "third"] {
            cache
                .store(&key(name), None, name, 100, [9_u8; 40].as_slice())
                .await
                .unwrap();
        }
        assert!(
            cache.get(&key("shared")).await.is_none(),
            "the least recently used entry left"
        );
        assert!(cache.get(&key("second")).await.is_some());
        assert!(cache.get(&key("third")).await.is_some());
        assert!(cache.total_bytes().await <= 100);
    }
}
