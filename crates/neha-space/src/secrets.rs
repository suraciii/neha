//! Credentials encrypted at rest.
//!
//! Vault values are sealed for SQLite. Provider keys, MCP credentials, and the
//! VAPID key remain files in the Space's `secrets` directory. All use AES-256-GCM
//! under a master key from `NEHA_MASTER_KEY`, or from a 0600 file the Space
//! creates on first use.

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

/// The domain separator and field layout bound into every Vault value.
const VAULT_AAD_PREFIX: &[u8] = b"neha/vault/v1\0";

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

    /// Seals one Vault value for storage beside the record.
    ///
    /// The entry, owner, and generation are authenticated as associated data, so
    /// a row copied under another identity or generation cannot be opened.
    pub fn seal_vault_value(
        &self,
        entry: Id,
        owner: Id,
        sealed: Id,
        value: &str,
    ) -> Result<Vec<u8>, SecretsError> {
        self.seal_with_aad(value.as_bytes(), &vault_aad(entry, owner, sealed))
    }

    /// Opens one Vault value only for the identity and generation that sealed it.
    pub fn open_vault_value(
        &self,
        entry: Id,
        owner: Id,
        sealed: Id,
        bytes: &[u8],
    ) -> Result<String, SecretsError> {
        let plain = self.open_with_aad(bytes, &vault_aad(entry, owner, sealed))?;
        String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)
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
        let _ = self.remove_mcp_credential(server, user);
    }

    /// Removes one MCP credential slot and reports a filesystem failure.
    pub fn remove_mcp_credential(&self, server: Id, user: Option<Id>) -> Result<(), SecretsError> {
        match fs::remove_file(
            self.directory
                .join(mcp_directory(server))
                .join(mcp_file(user)),
        ) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SecretsError::Io(error)),
        }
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

    /// Seals a value only this Space can read back.
    pub(crate) fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretsError> {
        self.seal_with_aad(plaintext, &[])
    }

    fn seal_with_aad(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| SecretsError::Key)?;
        let mut nonce = [0_u8; NONCE_BYTES];
        rand::rng().fill_bytes(&mut nonce);
        let sealed = cipher
            .encrypt(
                &Nonce::from(nonce),
                aes_gcm::aead::Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| SecretsError::Encrypt)?;
        let mut bytes = Vec::with_capacity(NONCE_BYTES + sealed.len());
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&sealed);

        Ok(bytes)
    }

    /// Opens a value [`Self::seal`] sealed.
    pub(crate) fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, SecretsError> {
        self.open_with_aad(sealed, &[])
    }

    fn open_with_aad(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
        if sealed.len() <= NONCE_BYTES {
            return Err(SecretsError::Corrupt);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_BYTES);
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| SecretsError::Key)?;
        cipher
            .decrypt(
                &Nonce::try_from(nonce).map_err(|_| SecretsError::Decrypt)?,
                aes_gcm::aead::Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| SecretsError::Decrypt)
    }
}

fn vault_aad(entry: Id, owner: Id, sealed: Id) -> Vec<u8> {
    let mut aad = Vec::with_capacity(VAULT_AAD_PREFIX.len() + 3 * 36);
    aad.extend_from_slice(VAULT_AAD_PREFIX);
    aad.extend_from_slice(entry.to_string().as_bytes());
    aad.push(0);
    aad.extend_from_slice(owner.to_string().as_bytes());
    aad.push(0);
    aad.extend_from_slice(sealed.to_string().as_bytes());
    aad
}

fn provider_file(provider: Id) -> String {
    format!("provider-{provider}.key")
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
    async fn two_spaces_have_different_master_keys() {
        let directory = tempfile::tempdir().unwrap();
        let first = Home::open(directory.path().join("first")).unwrap();
        let second = Home::open(directory.path().join("second")).unwrap();
        Secrets::load(&first).unwrap();
        Secrets::load(&second).unwrap();
        let first_key = fs::read(first.root().join("secrets").join("master.key")).unwrap();
        let second_key = fs::read(second.root().join("secrets").join("master.key")).unwrap();
        assert_ne!(first_key, second_key);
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

    #[test]
    fn a_vault_value_is_bound_to_its_entry_owner_and_generation() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let entry = Id::new();
        let owner = Id::new();
        let sealed = Id::new();
        let value = "sk-vault-value";
        let bytes = secrets
            .seal_vault_value(entry, owner, sealed, value)
            .unwrap();

        assert_eq!(
            secrets
                .open_vault_value(entry, owner, sealed, &bytes)
                .unwrap(),
            value
        );
        assert!(
            !bytes
                .windows(value.len())
                .any(|window| window == value.as_bytes())
        );
        for (entry, owner, sealed) in [
            (Id::new(), owner, sealed),
            (entry, Id::new(), sealed),
            (entry, owner, Id::new()),
        ] {
            assert!(matches!(
                secrets.open_vault_value(entry, owner, sealed, &bytes),
                Err(SecretsError::Decrypt)
            ));
        }
    }

    #[test]
    fn a_different_master_key_cannot_open_a_vault_value() {
        let first = tempfile::tempdir().unwrap();
        let first_home = Home::open(first.path()).unwrap();
        let entry = Id::new();
        let owner = Id::new();
        let sealed = Id::new();
        let bytes = Secrets::load(&first_home)
            .unwrap()
            .seal_vault_value(entry, owner, sealed, "sk-vault-value")
            .unwrap();

        let second = tempfile::tempdir().unwrap();
        let second_home = Home::open(second.path()).unwrap();
        assert!(matches!(
            Secrets::load(&second_home)
                .unwrap()
                .open_vault_value(entry, owner, sealed, &bytes),
            Err(SecretsError::Decrypt)
        ));
    }
}
