//! Provider credentials encrypted at rest.
//!
//! A Provider's API key and a Vault entry's value live in the Space's
//! `secrets` directory, sealed with AES-256-GCM under a master key. The master
//! key comes from `NEHA_MASTER_KEY`, or from a 0600 file the Space creates on
//! first use.

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use rand::Rng as _;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::home::Home;

const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;
const VAPID_BYTES: usize = 32;

/// The Space's sealed credentials.
pub struct Secrets {
    key: [u8; KEY_BYTES],
    directory: PathBuf,
}

impl Secrets {
    /// Loads the master key, creating it on first use.
    pub fn load(home: &Home) -> Result<Self, SecretsError> {
        let directory = home.root().join("secrets");
        let key = match std::env::var("NEHA_MASTER_KEY") {
            Ok(text) => parse_master_key(&text)?,
            Err(_) => load_or_create_master_key(&directory.join("master.key"))?,
        };

        Ok(Self { key, directory })
    }

    /// Returns a fingerprint of an identity command's payload that only this
    /// Space can check.
    ///
    /// A password command's answer is recorded with this fingerprint, so a
    /// retry with the same payload matches and the command table never holds a
    /// digest of a password that a guess could confirm.
    pub(crate) fn command_fingerprint(&self, domain: &str, payload: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"neha command fingerprint");
        hasher.update(domain.as_bytes());
        hasher.update([0_u8]);
        hasher.update(self.key);
        hasher.update(payload);
        format!("v2:{}", URL_SAFE_NO_PAD.encode(hasher.finalize()))
    }

    /// Seals a Provider's API key to its file.
    pub fn store_provider_key(&self, provider: Id, api_key: &str) -> Result<(), SecretsError> {
        let sealed = self.seal(api_key.as_bytes())?;
        write_private(&self.directory.join(provider_file(provider)), &sealed)
    }

    /// Removes a Provider key that no command recorded.
    pub fn discard_provider_key(&self, provider: Id) {
        let _ = fs::remove_file(self.directory.join(provider_file(provider)));
    }

    /// Seals one Vault entry's value generation to its immutable file.
    ///
    /// A value's file is named by the entry and by the generation its record
    /// event names (`vault-<entry>-<sealed>.key`), so a save and a replacement
    /// never overwrite bytes a reader may already be opening. The write and
    /// the directory entry are synced before this returns: the caller appends
    /// the event that names the generation next.
    pub fn store_vault_value(
        &self,
        entry: Id,
        sealed: Id,
        value: &str,
    ) -> Result<(), SecretsError> {
        let bytes = self.seal(value.as_bytes())?;
        // A generation is immutable: an existing file is never truncated, so a
        // reused identifier is refused instead of destroying sealed bytes.
        write_private_new(
            &self.directory.join(vault_generation_file(entry, sealed)),
            &bytes,
        )?;
        sync_directory(&self.directory)
    }

    /// Seals one Vault entry's replacement value as a new generation.
    ///
    /// The write is the same as a save's: the record's `VaultUpdated.sealed`
    /// names the new generation, and the previous generation is deleted only
    /// after the record holds the replacement.
    pub fn replace_vault_value(
        &self,
        entry: Id,
        sealed: Id,
        value: &str,
    ) -> Result<(), SecretsError> {
        self.store_vault_value(entry, sealed, value)
    }

    /// Opens one Vault entry's value through the generation its record names.
    ///
    /// `Some(generation)` reads exactly that immutable file. A missing or
    /// corrupt generation is an error, never a fallback to an older value: the
    /// record names the value the User expects, and delivering an older one
    /// would be delivering a value the record replaced. `None` is a record
    /// written before the sealed reference existed; its value lives in the
    /// legacy `vault-<entry>.key`, and a missing legacy file is `Ok(None)`
    /// because such a record can name an entry whose value was discarded.
    pub fn vault_value(
        &self,
        entry: Id,
        sealed: Option<Id>,
    ) -> Result<Option<String>, SecretsError> {
        let path = match sealed {
            Some(sealed) => self.directory.join(vault_generation_file(entry, sealed)),
            None => self.directory.join(vault_legacy_file(entry)),
        };
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return match sealed {
                    Some(_) => Err(SecretsError::Missing),
                    None => Ok(None),
                };
            }
            Err(error) => return Err(SecretsError::Io(error)),
        };
        let plain = self.open(&bytes)?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| SecretsError::Corrupt)
    }

    /// Removes one Vault generation's file.
    ///
    /// The caller uses this after an append proved the replacement did not
    /// commit, and as best-effort cleanup of the generation a replacement
    /// superseded.
    pub fn discard_sealed_vault_value(&self, entry: Id, sealed: Id) {
        let _ = fs::remove_file(self.directory.join(vault_generation_file(entry, sealed)));
    }

    /// Removes the legacy value file of one entry, when it has one.
    pub fn discard_legacy_vault_value(&self, entry: Id) {
        let _ = fs::remove_file(self.directory.join(vault_legacy_file(entry)));
    }

    /// Removes every file the Space keeps for one Vault entry.
    ///
    /// That is every generation, the legacy file, and any staging leftovers an
    /// older build wrote. Removal paths use this so no sealed value stays on
    /// disk for an entry the record no longer names; a file already gone is
    /// success and a failure is reported after the rest were removed.
    pub fn discard_vault_value(&self, entry: Id) -> Result<(), SecretsError> {
        let prefix = format!("vault-{entry}");
        let listing = match fs::read_dir(&self.directory) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(SecretsError::Io(error)),
        };
        let mut first_error = None;
        for file in listing {
            let file = file.map_err(SecretsError::Io)?;
            let name = file.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            // Entry identifiers are fixed width, so this prefix names this
            // entry and no other.
            if !name.starts_with(&prefix) {
                continue;
            }
            match fs::remove_file(file.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(SecretsError::Io(error));
                    }
                }
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Seals one MCP server's credential for the Space or one User.
    ///
    /// A server's credential is never in the record and never reaches a
    /// Computer: only the Space reads it when it calls the server.
    pub fn store_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
        credential: &str,
    ) -> Result<(), SecretsError> {
        let directory = self.directory.join(mcp_directory(server));
        if let Err(error) = fs::create_dir_all(&directory) {
            return Err(SecretsError::Io(error));
        }
        let sealed = self.seal(credential.as_bytes())?;
        write_private(&directory.join(mcp_file(user)), &sealed)
    }

    /// Removes every credential of one MCP server.
    ///
    /// A server that holds no credential is already clean, so a missing
    /// directory is success. Any other failure is reported: the caller's
    /// record may already say the server is gone, and hiding a credential it
    /// could not delete would leave a secret behind.
    ///
    /// # Errors
    ///
    /// Returns [`SecretsError::Io`] when the server's directory exists but
    /// cannot be removed.
    pub fn discard_mcp_server(&self, server: Id) -> Result<(), SecretsError> {
        match fs::remove_dir_all(self.directory.join(mcp_directory(server))) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SecretsError::Io(error)),
        }
    }

    /// Removes one MCP server's credential for the Space or one User.
    pub fn discard_mcp_credential(&self, server: Id, user: Option<Id>) {
        let _ = fs::remove_file(
            self.directory
                .join(mcp_directory(server))
                .join(mcp_file(user)),
        );
    }

    /// Opens one MCP server's credential, when one is stored.
    pub fn mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Option<String>, SecretsError> {
        let path = self
            .directory
            .join(mcp_directory(server))
            .join(mcp_file(user));
        let sealed = match fs::read(&path) {
            Ok(sealed) => sealed,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(SecretsError::Io(error)),
        };
        let plain = self.open(&sealed)?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| SecretsError::Corrupt)
    }

    /// Opens a Provider's API key.
    pub fn provider_key(&self, provider: Id) -> Result<String, SecretsError> {
        let sealed = fs::read(self.directory.join(provider_file(provider)))?;
        let plain = self.open(&sealed)?;
        String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)
    }

    /// Returns the VAPID signing key, creating it on first use.
    ///
    /// The key is sealed under the Space's master key. Rotating it silently
    /// would invalidate every browser subscription, so a missing key is the
    /// only case that writes a new one.
    pub fn vapid_private_key(&self) -> Result<[u8; VAPID_BYTES], SecretsError> {
        let path = self.directory.join("vapid.key");
        if path.exists() {
            let sealed = fs::read(&path)?;
            let plain = self.open(&sealed)?;
            return plain.try_into().map_err(|_| SecretsError::Corrupt);
        }
        let mut key = [0_u8; VAPID_BYTES];
        loop {
            rand::rng().fill_bytes(&mut key);
            // A VAPID key is a P-256 scalar. Reject the vanishingly rare
            // random value that is zero or above the curve order.
            if p256::SecretKey::from_slice(&key).is_ok() {
                break;
            }
        }
        let sealed = self.seal(&key)?;
        write_private(&path, &sealed)?;

        Ok(key)
    }

    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretsError> {
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| SecretsError::Key)?;
        let mut nonce = [0_u8; NONCE_BYTES];
        rand::rng().fill_bytes(&mut nonce);
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .map_err(|_| SecretsError::Encrypt)?;
        let mut bytes = Vec::with_capacity(NONCE_BYTES + sealed.len());
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&sealed);

        Ok(bytes)
    }

    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, SecretsError> {
        if sealed.len() <= NONCE_BYTES {
            return Err(SecretsError::Corrupt);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_BYTES);
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| SecretsError::Key)?;
        cipher
            .decrypt(Nonce::from_slice(nonce), ciphertext)
            .map_err(|_| SecretsError::Decrypt)
    }
}

fn provider_file(provider: Id) -> String {
    format!("provider-{provider}.key")
}

/// The file that holds the legacy value of one Vault entry.
///
/// A record written before the sealed reference existed names no generation;
/// its value is read from this path.
fn vault_legacy_file(entry: Id) -> String {
    format!("vault-{entry}.key")
}

/// The file that holds one immutable generation of a Vault entry's value.
///
/// The record event names the generation, so a replacement writes a new file
/// instead of overwriting one a reader may be opening.
fn vault_generation_file(entry: Id, sealed: Id) -> String {
    format!("vault-{entry}-{sealed}.key")
}

/// The directory that holds one MCP server's credentials.
fn mcp_directory(server: Id) -> String {
    format!("mcp-{server}")
}

/// The file that holds one credential of a server.
///
/// A User's credential and the Space's are separate files, so one never
/// stands in for the other.
fn mcp_file(user: Option<Id>) -> String {
    match user {
        Some(user) => format!("user-{user}.key"),
        None => "space.key".to_owned(),
    }
}

fn load_or_create_master_key(path: &PathBuf) -> Result<[u8; KEY_BYTES], SecretsError> {
    if path.exists() {
        let bytes = fs::read(path)?;
        return bytes.try_into().map_err(|_| SecretsError::Corrupt);
    }

    let mut key = [0_u8; KEY_BYTES];
    rand::rng().fill_bytes(&mut key);
    write_private(path, &key)?;

    Ok(key)
}

fn parse_master_key(text: &str) -> Result<[u8; KEY_BYTES], SecretsError> {
    if let Ok(bytes) = URL_SAFE_NO_PAD.decode(text)
        && bytes.len() == KEY_BYTES
    {
        return bytes.try_into().map_err(|_| SecretsError::Corrupt);
    }
    let bytes = decode_hex(text).ok_or(SecretsError::KeyFormat)?;
    bytes.try_into().map_err(|_| SecretsError::KeyFormat)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() != KEY_BYTES * 2 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

/// Makes a creation, rename, or removal in the secrets directory durable.
///
/// A directory handle is a Unix concept; on Windows the entries and their
/// contents are flushed by the writable handles that wrote them.
fn sync_directory(directory: &std::path::Path) -> Result<(), SecretsError> {
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;

    Ok(())
}

fn write_private(path: &PathBuf, bytes: &[u8]) -> Result<(), SecretsError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    // Syncing the writable handle is what makes this durable on Windows too:
    // FlushFileBuffers needs write access, and a reopened read-only handle
    // cannot provide it.
    file.sync_all()?;

    Ok(())
}

/// Creates a new private file, refusing to replace an existing one.
///
/// A Vault generation is immutable: its identifier is unique, and a file that
/// already holds it is never truncated or overwritten. An existing path is an
/// error, so a bug that reuses a generation cannot destroy the bytes a reader
/// may already be opening.
fn write_private_new(path: &PathBuf, bytes: &[u8]) -> Result<(), SecretsError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    // Syncing the writable handle is what makes this durable on Windows too:
    // FlushFileBuffers needs write access, and a reopened read-only handle
    // cannot provide it.
    file.sync_all()?;

    Ok(())
}

/// A credential cannot be sealed or opened.
#[derive(Debug, Error)]
pub enum SecretsError {
    /// The secrets directory cannot be read or written.
    #[error("cannot use the secrets directory: {0}")]
    Io(#[from] std::io::Error),
    /// The master key has the wrong form.
    #[error("NEHA_MASTER_KEY must be 32 bytes, base64url or hex")]
    KeyFormat,
    /// The cipher cannot use the key.
    #[error("the master key is not usable")]
    Key,
    /// Sealing failed.
    #[error("cannot seal the credential")]
    Encrypt,
    /// The generation a record names has no sealed file.
    #[error("the sealed Vault value is missing")]
    Missing,
    /// Opening failed, most likely because the master key changed.
    #[error("cannot open the credential")]
    Decrypt,
    /// A stored value does not decode.
    #[error("the credential file is corrupt")]
    Corrupt,
}

#[cfg(test)]
mod tests {
    use std::fs;

    use neha::id::Id;

    use super::{Secrets, SecretsError};
    use crate::home::Home;

    #[tokio::test]
    async fn seals_and_opens_a_provider_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let provider = Id::new();

        secrets.store_provider_key(provider, "sk-secret").unwrap();
        let opened = secrets.provider_key(provider).unwrap();

        assert_eq!(opened, "sk-secret");
        let raw = fs::read(
            home.root()
                .join("secrets")
                .join(format!("provider-{provider}.key")),
        )
        .unwrap();
        assert!(!raw.windows(9).any(|window| window == b"sk-secret"));
    }

    #[tokio::test]
    async fn a_reopened_space_opens_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let provider = Id::new();
        Secrets::load(&home)
            .unwrap()
            .store_provider_key(provider, "sk-secret")
            .unwrap();

        let opened = Secrets::load(&home)
            .unwrap()
            .provider_key(provider)
            .unwrap();

        assert_eq!(opened, "sk-secret");
    }

    #[tokio::test]
    async fn a_different_master_key_cannot_open_the_file() {
        let first = tempfile::tempdir().unwrap();
        let first_home = Home::open(first.path()).unwrap();
        let provider = Id::new();
        Secrets::load(&first_home)
            .unwrap()
            .store_provider_key(provider, "sk-secret")
            .unwrap();
        let sealed = fs::read(
            first_home
                .root()
                .join("secrets")
                .join(format!("provider-{provider}.key")),
        )
        .unwrap();

        let second = tempfile::tempdir().unwrap();
        let second_home = Home::open(second.path()).unwrap();
        fs::write(
            second_home
                .root()
                .join("secrets")
                .join(format!("provider-{provider}.key")),
            sealed,
        )
        .unwrap();
        let error = Secrets::load(&second_home).unwrap().provider_key(provider);

        assert!(matches!(error, Err(SecretsError::Decrypt)));
    }

    #[test]
    fn a_missing_credential_directory_is_already_clean() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let server = Id::new();

        secrets.discard_mcp_server(server).unwrap();

        secrets
            .store_mcp_credential(server, None, "space-token")
            .unwrap();
        secrets.discard_mcp_server(server).unwrap();
        assert_eq!(secrets.mcp_credential(server, None).unwrap(), None);
    }

    #[test]
    fn a_credential_directory_that_cannot_be_removed_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let server = Id::new();
        // A plain file where the server's directory belongs: the removal fails,
        // and a failure must not pass as a finished cleanup.
        fs::write(
            home.root().join("secrets").join(format!("mcp-{server}")),
            "blocked",
        )
        .unwrap();

        assert!(secrets.discard_mcp_server(server).is_err());
    }

    /// The directory that holds one Space's sealed files.
    fn secrets_dir(home: &Home) -> std::path::PathBuf {
        home.root().join("secrets")
    }

    #[tokio::test]
    async fn a_saved_generation_reads_its_own_value() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();
        let generation = Id::new();
        let value = "sk-vault-never-on-disk";

        secrets.store_vault_value(entry, generation, value).unwrap();

        assert_eq!(
            secrets
                .vault_value(entry, Some(generation))
                .unwrap()
                .as_deref(),
            Some(value)
        );
        let path = secrets_dir(&home).join(super::vault_generation_file(entry, generation));
        let raw = fs::read(&path).unwrap();
        assert!(
            !raw.windows(value.len())
                .any(|window| window == value.as_bytes()),
            "the stored bytes carry no plaintext"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "the sealed value is private to the Space"
            );
        }
    }

    #[tokio::test]
    async fn a_missing_or_corrupt_generation_never_falls_back_to_an_older_value() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();
        let old = Id::new();
        let new = Id::new();
        secrets
            .store_vault_value(entry, old, "sk-vault-old-value")
            .unwrap();
        secrets
            .store_vault_value(entry, new, "sk-vault-new-value")
            .unwrap();
        let path = secrets_dir(&home).join(super::vault_generation_file(entry, new));

        // The generation a record names is gone; the older generation is still
        // on disk, but it is not the value the record names.
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            secrets.vault_value(entry, Some(new)),
            Err(SecretsError::Missing)
        ));
        assert_eq!(
            secrets.vault_value(entry, Some(old)).unwrap().as_deref(),
            Some("sk-vault-old-value"),
            "the older generation was not silently substituted"
        );

        // A corrupt generation is an error too, never the older value.
        fs::write(&path, b"not sealed").unwrap();
        assert!(matches!(
            secrets.vault_value(entry, Some(new)),
            Err(SecretsError::Corrupt)
        ));
    }

    #[tokio::test]
    async fn a_legacy_record_reads_the_legacy_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();

        // A record written before the sealed reference can name an entry whose
        // value was discarded.
        assert_eq!(secrets.vault_value(entry, None).unwrap(), None);

        let sealed = secrets.seal(b"sk-legacy-value").unwrap();
        super::write_private(
            &secrets_dir(&home).join(super::vault_legacy_file(entry)),
            &sealed,
        )
        .unwrap();
        assert_eq!(
            secrets.vault_value(entry, None).unwrap().as_deref(),
            Some("sk-legacy-value")
        );

        // A legacy file that does not open is an error, not a missing value.
        fs::write(
            secrets_dir(&home).join(super::vault_legacy_file(entry)),
            b"not sealed",
        )
        .unwrap();
        assert!(matches!(
            secrets.vault_value(entry, None),
            Err(SecretsError::Corrupt)
        ));
    }

    #[test]
    fn discarding_an_entry_removes_every_generation_and_legacy_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();
        let first = Id::new();
        let second = Id::new();
        let other = Id::new();
        let other_generation = Id::new();
        secrets
            .store_vault_value(entry, first, "sk-vault-first-value")
            .unwrap();
        secrets
            .store_vault_value(entry, second, "sk-vault-second-value")
            .unwrap();
        secrets
            .store_vault_value(other, other_generation, "sk-other-value")
            .unwrap();
        // Staging leftovers an older build could have written, and a legacy
        // file for the entry: all of them belong to the entry.
        let directory = secrets_dir(&home);
        fs::write(directory.join(format!("vault-{entry}.key.next")), b"stale").unwrap();
        fs::write(directory.join(format!("vault-{entry}.pending")), b"stale").unwrap();
        fs::write(directory.join(super::vault_legacy_file(entry)), b"stale").unwrap();

        secrets.discard_vault_value(entry).unwrap();

        let leftovers: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&format!("vault-{entry}")))
            .collect();
        assert!(
            leftovers.is_empty(),
            "every generation is gone: {leftovers:?}"
        );
        assert_eq!(
            secrets
                .vault_value(other, Some(other_generation))
                .unwrap()
                .as_deref(),
            Some("sk-other-value"),
            "another entry's generation is untouched"
        );
        // Discarding an absent entry is success.
        secrets.discard_vault_value(entry).unwrap();
    }

    #[test]
    fn a_generation_never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();
        let generation = Id::new();

        secrets
            .store_vault_value(entry, generation, "sk-first-value")
            .unwrap();
        let path = secrets_dir(&home).join(super::vault_generation_file(entry, generation));
        let bytes_before = fs::read(&path).unwrap();

        let refused = secrets.store_vault_value(entry, generation, "sk-second-value");

        assert!(
            matches!(
                refused,
                Err(SecretsError::Io(ref error))
                    if error.kind() == std::io::ErrorKind::AlreadyExists
            ),
            "a reused generation is refused, never truncated: {refused:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes_before);
        assert_eq!(
            secrets
                .vault_value(entry, Some(generation))
                .unwrap()
                .as_deref(),
            Some("sk-first-value")
        );
    }
}
