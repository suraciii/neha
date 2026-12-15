//! Deployment keys that seal per-Space master keys.
//!
//! `NEHA_KEK` carries a base64url or hexadecimal key. `NEHA_KEK_FILE` names a
//! raw 32-byte file readable only by its owner; symlinks are rejected, so a
//! Kubernetes deployment supplies the key through the Secret environment. A
//! future KMS provider can implement [`KekProvider`] without changing the
//! storage contract.

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use thiserror::Error;

use crate::crypto::{self, KEY_BYTES};

const MASTER_KEY_AAD_PREFIX: &[u8] = b"neha/master-key/v1\0";

/// Supplies the deployment key-encryption key.
pub trait KekProvider: Send + Sync {
    /// Loads the 32-byte KEK without logging or exposing it in errors.
    fn load(&self) -> Result<[u8; 32], KekError>;
}

/// A KEK supplied in `NEHA_KEK`.
#[derive(Clone)]
pub struct EnvKek {
    key: [u8; KEY_BYTES],
}

impl EnvKek {
    /// Wraps an already decoded key.
    #[must_use]
    pub const fn from_bytes(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Decodes a base64url or hexadecimal environment value.
    pub fn from_text(text: &str) -> Result<Self, KekError> {
        let text = text.trim();
        if let Ok(bytes) = URL_SAFE_NO_PAD.decode(text)
            && bytes.len() == KEY_BYTES
        {
            return bytes
                .try_into()
                .map(|key| Self { key })
                .map_err(|_| KekError::InvalidFormat);
        }
        let bytes = decode_hex(text).ok_or(KekError::InvalidFormat)?;
        bytes
            .try_into()
            .map(|key| Self { key })
            .map_err(|_| KekError::InvalidFormat)
    }
}

impl std::fmt::Debug for EnvKek {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EnvKek")
            .field("source", &"NEHA_KEK")
            .finish_non_exhaustive()
    }
}

impl KekProvider for EnvKek {
    fn load(&self) -> Result<[u8; 32], KekError> {
        Ok(self.key)
    }
}

/// A KEK read from an owner-only raw file named by `NEHA_KEK_FILE`.
#[derive(Clone, Debug)]
pub struct FileKek {
    path: PathBuf,
}

impl FileKek {
    /// Wraps a file path without reading it.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl KekProvider for FileKek {
    fn load(&self) -> Result<[u8; 32], KekError> {
        #[cfg(not(unix))]
        {
            let metadata =
                std::fs::symlink_metadata(&self.path).map_err(|source| KekError::Read {
                    path: self.path.clone(),
                    source,
                })?;
            if metadata.file_type().is_symlink() {
                return Err(KekError::Symlink);
            }
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(&self.path).map_err(|source| {
            #[cfg(unix)]
            if source.raw_os_error() == Some(libc::ELOOP) {
                return KekError::Symlink;
            }
            KekError::Read {
                path: self.path.clone(),
                source,
            }
        })?;
        let metadata = file.metadata().map_err(|source| KekError::Read {
            path: self.path.clone(),
            source,
        })?;
        if !metadata.is_file() {
            return Err(KekError::InvalidFile);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = metadata.permissions().mode();
            if mode & 0o077 != 0 || mode & 0o400 == 0 {
                return Err(KekError::InvalidPermissions);
            }
        }
        let mut bytes = Vec::with_capacity(KEY_BYTES + 1);
        file.take(KEY_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| KekError::Read {
                path: self.path.clone(),
                source,
            })?;
        if bytes.len() != KEY_BYTES {
            return Err(KekError::InvalidLength);
        }
        bytes.try_into().map_err(|_| KekError::InvalidLength)
    }
}

/// Selects `NEHA_KEK`, then `NEHA_KEK_FILE`, or returns no provider.
pub fn from_env() -> Result<Option<Arc<dyn KekProvider>>, KekError> {
    from_env_lookup(|name| std::env::var_os(name))
}

/// Selects `NEHA_KEK`, then `NEHA_KEK_FILE`, from a caller-supplied environment
/// lookup.
pub fn from_env_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Arc<dyn KekProvider>>, KekError> {
    if let Some(value) = lookup("NEHA_KEK") {
        let text = value.to_str().ok_or(KekError::NotUtf8)?;
        return Ok(Some(Arc::new(EnvKek::from_text(text)?)));
    }
    if let Some(value) = lookup("NEHA_KEK_FILE") {
        if value.is_empty() {
            return Err(KekError::InvalidFilePath);
        }
        return Ok(Some(Arc::new(FileKek::new(PathBuf::from(value)))));
    }
    Ok(None)
}

/// Seals one Space master key with its persistent identity as associated data.
#[doc(hidden)]
pub fn seal_master_key(
    kek: &[u8; KEY_BYTES],
    space_scope: &str,
    master_key: &[u8; KEY_BYTES],
) -> Result<Vec<u8>, KekError> {
    validate_scope(space_scope)?;
    crypto::seal(kek, master_key, &master_key_aad(space_scope)).map_err(|_| KekError::Encrypt)
}

/// Opens one Space master key only for the identity that sealed it.
#[doc(hidden)]
pub fn open_master_key(
    kek: &[u8; KEY_BYTES],
    space_scope: &str,
    sealed: &[u8],
) -> Result<[u8; KEY_BYTES], KekError> {
    validate_scope(space_scope)?;
    let plain =
        crypto::open(kek, sealed, &master_key_aad(space_scope)).map_err(|_| KekError::Decrypt)?;
    plain.try_into().map_err(|_| KekError::Decrypt)
}

fn master_key_aad(space_scope: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(MASTER_KEY_AAD_PREFIX.len() + space_scope.len());
    aad.extend_from_slice(MASTER_KEY_AAD_PREFIX);
    aad.extend_from_slice(space_scope.as_bytes());
    aad
}

fn validate_scope(space_scope: &str) -> Result<(), KekError> {
    if space_scope.is_empty() || space_scope.contains('\0') {
        return Err(KekError::InvalidScope);
    }
    Ok(())
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || text.len() != KEY_BYTES * 2 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

/// A deployment KEK is absent, malformed, unreadable, or cannot open a master
/// key. Errors never contain key material.
#[derive(Debug, Error)]
pub enum KekError {
    #[error("NEHA_KEK is not UTF-8")]
    NotUtf8,
    #[error("NEHA_KEK must be 32 bytes, base64url or hex")]
    InvalidFormat,
    #[error("NEHA_KEK_FILE must name a file")]
    InvalidFilePath,
    #[error("cannot read the KEK file {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the KEK file must be a regular file")]
    InvalidFile,
    #[error("the KEK file must not be a symlink; set NEHA_KEK from the Secret environment")]
    Symlink,
    #[error("the KEK file must be readable only by its owner, for example with mode 0600")]
    InvalidPermissions,
    #[error("the KEK file must contain exactly 32 bytes")]
    InvalidLength,
    #[error("the Space identity cannot be used for master-key sealing")]
    InvalidScope,
    #[error("cannot seal the Space master key")]
    Encrypt,
    #[error("cannot open the Space master key; check the KEK and Space identity")]
    Decrypt,
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    use super::{
        EnvKek, FileKek, KekError, KekProvider, from_env_lookup, open_master_key, seal_master_key,
    };

    #[test]
    fn a_master_key_is_bound_to_its_space_and_ciphertext() {
        let kek = [7_u8; 32];
        let master_key = [9_u8; 32];
        let sealed = seal_master_key(&kek, "space-a", &master_key).unwrap();
        assert_eq!(
            open_master_key(&kek, "space-a", &sealed).unwrap(),
            master_key
        );
        assert!(open_master_key(&kek, "space-b", &sealed).is_err());
        assert!(open_master_key(&[8_u8; 32], "space-a", &sealed).is_err());
        let mut tampered = sealed;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(open_master_key(&kek, "space-a", &tampered).is_err());
    }

    #[test]
    fn an_environment_key_accepts_base64url_and_hex_without_echoing_it() {
        let key = [0xab_u8; 32];
        let hex = "ab".repeat(32);
        let base64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
        assert_eq!(EnvKek::from_text(&hex).unwrap().load().unwrap(), key);
        assert_eq!(
            EnvKek::from_text(&"AB".repeat(32)).unwrap().load().unwrap(),
            key
        );
        assert_eq!(EnvKek::from_text(&base64).unwrap().load().unwrap(), key);
        for invalid in ["", "0", "0".repeat(63).as_str()] {
            assert!(EnvKek::from_text(invalid).is_err(), "{invalid:?}");
        }
        let error = EnvKek::from_text("REVIEW_SECRET_MARKER")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("REVIEW_SECRET_MARKER"), "{error}");
        assert!(error.contains("32 bytes"), "{error}");
        assert!(EnvKek::from_text(&"😀".repeat(16)).is_err());
    }

    #[test]
    fn environment_lookup_prefers_the_inline_key_and_rejects_empty_paths() {
        let text = "ab".repeat(32);
        let mut lookup = |name: &str| match name {
            "NEHA_KEK" => Some(text.as_str().into()),
            "NEHA_KEK_FILE" => Some("/nonexistent".into()),
            _ => None,
        };
        assert_eq!(
            from_env_lookup(&mut lookup)
                .unwrap()
                .unwrap()
                .load()
                .unwrap(),
            [0xab_u8; 32]
        );
        assert!(matches!(
            from_env_lookup(|name| (name == "NEHA_KEK_FILE").then(std::ffi::OsString::new)),
            Err(KekError::InvalidFilePath)
        ));
        assert!(from_env_lookup(|_| None).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_key_is_owner_only_and_exactly_32_bytes() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("kek.key");
        std::fs::write(&path, [3_u8; 32]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(FileKek::new(&path).load().unwrap(), [3_u8; 32]);

        let link = directory.path().join("kek.link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(FileKek::new(&link).load(), Err(KekError::Symlink)));

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(FileKek::new(&path).load().is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&path, [3_u8; 31]).unwrap();
        assert!(FileKek::new(&path).load().is_err());
    }
}
