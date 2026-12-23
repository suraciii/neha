//! The deployment's pairwise subject key.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::HostingError;
use neha::deployment::DeploymentMode;

/// Where Hosting reads its 32-byte `host.key`.
#[derive(Clone)]
pub enum HostKeyStore {
    /// The default local file under the hosting root.
    File(PathBuf),
    /// A cluster Secret injected as 64 hexadecimal characters.
    Environment([u8; 32]),
}

impl std::fmt::Debug for HostKeyStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = match self {
            Self::File(_) => "file",
            Self::Environment(_) => "environment",
        };
        formatter
            .debug_struct("HostKeyStore")
            .field("source", &source)
            .finish_non_exhaustive()
    }
}

impl HostKeyStore {
    /// Selects the environment store when `NEHA_HOST_KEY` is present.
    pub fn from_env(root: &Path, deployment: DeploymentMode) -> Result<Self, HostingError> {
        Self::from_value(root, deployment, std::env::var_os("NEHA_HOST_KEY"))
    }

    fn from_value(
        root: &Path,
        deployment: DeploymentMode,
        value: Option<OsString>,
    ) -> Result<Self, HostingError> {
        match value {
            Some(value) => Self::environment(value),
            None if deployment.is_cluster() => Err(HostingError::Message(
                "a Cluster deployment requires NEHA_HOST_KEY".to_owned(),
            )),
            None => Ok(Self::File(root.join("host").join("host.key"))),
        }
    }

    /// Decodes an environment value without touching the filesystem.
    pub fn environment(value: OsString) -> Result<Self, HostingError> {
        let value = value
            .to_str()
            .ok_or_else(|| HostingError::Message("NEHA_HOST_KEY is not UTF-8".to_owned()))?;
        let value = value.trim();
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(HostingError::Message(
                "NEHA_HOST_KEY must be 64 hexadecimal characters".to_owned(),
            ));
        }
        let mut key = [0_u8; 32];
        let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
        debug_assert!(remainder.is_empty());
        for (byte, pair) in key.iter_mut().zip(pairs) {
            let high = hex_digit(pair[0]).ok_or_else(|| {
                HostingError::Message("NEHA_HOST_KEY must be hexadecimal".to_owned())
            })?;
            let low = hex_digit(pair[1]).ok_or_else(|| {
                HostingError::Message("NEHA_HOST_KEY must be hexadecimal".to_owned())
            })?;
            *byte = (high << 4) | low;
        }
        Ok(Self::Environment(key))
    }

    /// Loads the file key, creating it when absent, or returns the Secret key.
    pub fn load_or_create(&self) -> Result<[u8; 32], HostingError> {
        match self {
            Self::File(path) => {
                if let Ok(bytes) = std::fs::read(path) {
                    return bytes.try_into().map_err(|_| {
                        HostingError::Message("the host key is not 32 bytes".to_owned())
                    });
                }
                let mut key = [0_u8; 32];
                use rand::RngExt as _;
                rand::rng().fill(&mut key);
                write_private(path, &key)?;
                Ok(key)
            }
            Self::Environment(key) => Ok(*key),
        }
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Writes one private file atomically with mode 0600 on Unix.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut suffix = [0u8; 8];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut suffix);
    let mut hex_suffix = String::with_capacity(16);
    for byte in suffix {
        use std::fmt::Write as _;
        let _ = write!(&mut hex_suffix, "{byte:02x}");
    }
    let temporary = path.with_extension(format!("tmp-{}-{hex_suffix}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    use std::io::Write as _;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_key_is_created_once_and_reused() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostKeyStore::File(directory.path().join("host").join("host.key"));
        let first = store.load_or_create().unwrap();
        let second = store.load_or_create().unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 32);
    }

    #[test]
    fn an_environment_key_decodes_to_the_same_32_bytes() {
        let value = OsString::from("00".repeat(31) + "ff");
        let store = HostKeyStore::environment(value).unwrap();
        let key = store.load_or_create().unwrap();
        assert_eq!(key[31], 0xff);
        assert!(key[..31].iter().all(|byte| *byte == 0));
        assert!(HostKeyStore::environment(OsString::from("00")).is_err());
    }

    #[test]
    fn a_cluster_never_falls_back_to_a_pod_local_key() {
        let directory = tempfile::tempdir().unwrap();
        assert!(matches!(
            HostKeyStore::from_value(directory.path(), DeploymentMode::Cluster, None),
            Err(HostingError::Message(message)) if message.contains("NEHA_HOST_KEY")
        ));
        assert!(
            HostKeyStore::from_value(
                directory.path(),
                DeploymentMode::Cluster,
                Some(OsString::new()),
            )
            .is_err()
        );
        assert!(!directory.path().join("host/host.key").exists());
    }
}
