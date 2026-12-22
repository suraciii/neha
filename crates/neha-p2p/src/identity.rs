//! The Space's Ed25519 identity for the self-hosted P2P transport.
//!
//! One identity is stored at `$NEHA_HOME/host/p2p.key`: exactly 32 raw bytes,
//! the Ed25519 seed that both iroh's [`SecretKey`] and `ed25519-dalek` accept.
//! The public half is the iroh endpoint id; there is no second key format, and
//! the connect code's `space_endpoint_id` is this public key.

use std::{
    fmt, fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use iroh::{EndpointId, SecretKey};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The identity key cannot be loaded, created or published.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// The file or its directory could not be read or written.
    #[error("the p2p key at {path} cannot be read or written: {source}")]
    Io {
        /// The key path.
        path: PathBuf,
        /// The underlying operating-system error.
        #[source]
        source: io::Error,
    },
    /// The file does not contain exactly 32 raw key bytes.
    #[error("the p2p key at {path} must contain exactly 32 raw bytes")]
    Format {
        /// The key path.
        path: PathBuf,
    },
}

/// The Space's long-lived P2P identity.
///
/// `Debug` prints only the public endpoint id and slug; the secret seed is
/// never formatted and the iroh [`SecretKey`] zeroizes itself on drop.
#[derive(Clone)]
pub struct P2pIdentity {
    secret: SecretKey,
}

impl fmt::Debug for P2pIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pIdentity")
            .field("endpoint_id", &self.endpoint_id().fmt_short().to_string())
            .field("slug16", &self.slug16())
            .finish()
    }
}

impl P2pIdentity {
    /// Generates a fresh identity from the operating system's random source.
    #[must_use]
    pub fn generate() -> Self {
        Self {
            secret: SecretKey::generate(),
        }
    }

    /// Wraps an existing 32-byte Ed25519 seed.
    ///
    /// This is the same byte layout as the on-disk key and as
    /// `ed25519_dalek::SigningKey::from_bytes`.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self {
            secret: SecretKey::from_bytes(&bytes),
        }
    }

    /// Returns the raw 32-byte Ed25519 seed.
    ///
    /// Only persistence and interoperability code should need these bytes;
    /// prefer [`Self::secret_key`] when handing the key to iroh.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        self.secret.to_bytes()
    }

    /// Returns the iroh secret key for this identity.
    #[must_use]
    pub fn secret_key(&self) -> SecretKey {
        self.secret.clone()
    }

    /// Returns the public endpoint id that names this Space on the P2P network.
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.secret.public()
    }

    /// Returns the raw 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_bytes(&self) -> [u8; 32] {
        *self.secret.public().as_bytes()
    }

    /// Returns the 16-character host label derived from the public key:
    /// `base32_lower(SHA-256("neha-p2p-v1" || public_key)[..10])`.
    #[must_use]
    pub fn slug16(&self) -> String {
        slug16_of(self.endpoint_id())
    }

    /// Loads the key at `path`, creating and publishing it with mode 0600 when
    /// it does not exist yet.
    ///
    /// A new key is written to a private same-directory temporary file and
    /// published with a no-replace hard link, so a crash never leaves a
    /// half-written key and two concurrent first starts both end up reading
    /// the single key that won publication. Filesystems without hard-link
    /// support (FAT/exFAT/some FUSE mounts) fall back to exclusive creation
    /// directly on `path`. An existing malformed key is never overwritten.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        let io_error = |source: io::Error| IdentityError::Io {
            path: path.to_path_buf(),
            source,
        };
        let exists = match fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error(error)),
        };
        if !exists {
            create_private_parent(path).map_err(io_error)?;
            let identity = Self::generate();
            publish_private(path, &identity.to_bytes()).map_err(io_error)?;
        }
        let bytes = fs::read(path).map_err(io_error)?;
        let seed: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| IdentityError::Format {
                path: path.to_path_buf(),
            })?;
        ensure_private_permissions(path).map_err(io_error)?;
        Ok(Self::from_bytes(seed))
    }
}

/// Derives the 16-character host label for any endpoint id:
/// `base32_lower(SHA-256("neha-p2p-v1" || public_key)[..10])`.
///
/// The derivation is identical to [`P2pIdentity::slug16`], so a client can
/// compute the local bridge host label from the `space_endpoint_id` in a
/// connect code without holding the Space secret key.
#[must_use]
pub fn slug16_of(endpoint_id: EndpointId) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha-p2p-v1");
    hasher.update(endpoint_id.as_bytes());
    let digest = hasher.finalize();
    base32_lower(&digest[..10])
}

/// Unique suffix for temporary key files within one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Creates `path`'s parent directory when missing. Only a directory this call
/// creates is restricted to 0700; an existing parent (which may be a shared
/// directory such as `/tmp`) is never chmod-ed.
fn create_private_parent(path: &Path) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the p2p key path has no parent directory",
        ));
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    match fs::metadata(parent) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn publish_private(path: &Path, bytes: &[u8; 32]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the p2p key path has no parent",
        )
    })?;
    let Some(file_name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the p2p key path has no file name",
        ));
    };
    let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut temp_name = file_name.to_os_string();
    temp_name.push(format!(".tmp-{}-{serial}-{nanos}", std::process::id()));
    let temp = parent.join(temp_name);

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    drop(file);

    match fs::hard_link(&temp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&temp);
            sync_parent_dir(path);
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&temp);
            Ok(())
        }
        Err(error) if is_hard_link_unsupported(&error) => {
            let _ = fs::remove_file(&temp);
            match write_new_key_file(path, bytes) {
                Ok(true) => {
                    sync_parent_dir(path);
                    Ok(())
                }
                Ok(false) => Ok(()),
                Err(error) => Err(error),
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

/// Writes the key directly with `create_new(true)` so a concurrent winner is
/// never overwritten. Returns `Ok(false)` when the target already exists.
fn write_new_key_file(path: &Path, bytes: &[u8; 32]) -> io::Result<bool> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(true)
}

fn is_hard_link_unsupported(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices
    ) {
        return true;
    }
    // Linux VFS returns EPERM from link(2) on filesystems without hard-link
    // support such as FAT32, exFAT and some FUSE mounts. The private temp file
    // already proved write access to the parent directory.
    #[cfg(unix)]
    {
        error.kind() == io::ErrorKind::PermissionDenied
    }
    #[cfg(windows)]
    {
        // ERROR_INVALID_FUNCTION (1), ERROR_NOT_SAME_DEVICE (17), ERROR_NOT_SUPPORTED (50)
        matches!(error.raw_os_error(), Some(1 | 17 | 50))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Restricts an existing key file to owner read/write on Unix.
fn ensure_private_permissions(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let metadata = fs::symlink_metadata(path)?;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Lowercase RFC 4648 base32 (no padding), used for the 16-character slug.
fn base32_lower(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn ed25519_dalek_seed_has_the_same_public_key_as_iroh() {
        let seed = [42_u8; 32];
        let dalek = ed25519_dalek::SigningKey::from_bytes(&seed);
        let identity = P2pIdentity::from_bytes(seed);
        assert_eq!(dalek.verifying_key().to_bytes(), identity.public_bytes());
    }

    #[test]
    fn slug_matches_the_published_golden_value() {
        let identity = P2pIdentity::from_bytes([7_u8; 32]);
        assert_eq!(identity.slug16(), "27loajpwfzhrnydt");
        assert_eq!(identity.slug16().len(), 16);
        assert_eq!(slug16_of(identity.endpoint_id()), identity.slug16());
        let other = P2pIdentity::from_bytes([8_u8; 32]);
        assert_eq!(slug16_of(other.endpoint_id()), other.slug16());
        assert_ne!(slug16_of(other.endpoint_id()), identity.slug16());
    }

    #[test]
    fn load_or_create_writes_32_bytes_at_0600_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host").join("p2p.key");
        let created = P2pIdentity::load_or_create(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes, created.to_bytes());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "p2p.key must be 0600");
            let parent_mode = fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(parent_mode, 0o700, "a newly created host directory is 0700");
        }

        // A second call returns the on-disk key and leaves no temporary files.
        let loaded = P2pIdentity::load_or_create(&path).unwrap();
        assert_eq!(loaded.to_bytes(), created.to_bytes());
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["p2p.key".to_string()]);

        // An existing key is never replaced, even when its contents differ.
        let foreign = [9_u8; 32];
        fs::write(&path, foreign).unwrap();
        let loaded = P2pIdentity::load_or_create(&path).unwrap();
        assert_eq!(loaded.to_bytes(), foreign);
        assert_eq!(fs::read(&path).unwrap(), foreign);
    }

    #[cfg(unix)]
    #[test]
    fn load_or_create_tightens_loose_existing_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p2p.key");
        fs::write(&path, [5_u8; 32]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let loaded = P2pIdentity::load_or_create(&path).unwrap();
        assert_eq!(loaded.to_bytes(), [5_u8; 32]);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn malformed_existing_key_is_rejected_and_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p2p.key");
        let short = [1_u8; 31];
        fs::write(&path, short).unwrap();
        assert!(matches!(
            P2pIdentity::load_or_create(&path),
            Err(IdentityError::Format { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), short);
    }

    #[test]
    fn concurrent_first_starts_converge_on_one_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host").join("p2p.key");
        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers));
        let seeds: Vec<[u8; 32]> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let path = path.clone();
                    let barrier = Arc::clone(&barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        let identity = P2pIdentity::load_or_create(&path)
                            .expect("concurrent load_or_create must succeed");
                        identity.to_bytes()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        assert!(seeds.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(fs::read(&path).unwrap().len(), 32);
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["p2p.key".to_string()]);
    }

    #[test]
    fn debug_output_never_contains_the_secret_seed() {
        let identity = P2pIdentity::from_bytes([0xab; 32]);
        let debug = format!("{identity:?}");
        let seed_hex: String = [0xab_u8; 32]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert!(!debug.contains(&seed_hex), "{debug}");
        assert!(debug.contains(&identity.endpoint_id().fmt_short().to_string()));
        assert!(debug.contains(&identity.slug16()));
    }
}
