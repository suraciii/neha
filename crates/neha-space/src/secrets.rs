//! Credentials encrypted at rest.
//!
//! Vault values and auxiliary secrets use AES-256-GCM under one per-Space
//! master key. Local and unenveloped Standalone deployments use a 0600 file the
//! Space creates on first use. A Standalone
//! or Cluster deployment can seal that per-Space key in the database under a
//! deployment KEK. Auxiliary ciphertext lives in the database.

use std::fs;
use std::future::Future;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha::vault::SecretString;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::config::DeploymentMode;
use crate::home::Home;
use neha_crypto::crypto::{self, KEY_BYTES};
use neha_crypto::kek::{self, KekProvider};
use neha_record_sql::store::SecretWrite;
#[cfg(any(test, feature = "test-support"))]
use neha_record_sql::store::Store;

const VAPID_BYTES: usize = 32;

/// The domain separator and field layout bound into every Vault value.
const VAULT_AAD_PREFIX: &[u8] = b"neha/vault/v1\0";
/// The domain separator bound into every auxiliary secret.
const SECRET_AAD_PREFIX: &[u8] = b"neha/secret/v1\0";

/// The Space's sealed credentials.
pub struct Secrets {
    key: [u8; KEY_BYTES],
    /// The stable per-Space identity authenticated by every auxiliary secret.
    space_scope: String,
    store: Arc<dyn neha_record_sql::store::RecordBackend>,
    /// One single-flight gate per MCP credential slot a refresh may rewrite.
    ///
    /// A gate is process-local: two callers in one process coalesce into one
    /// token request, and a second process (or Pod) simply performs its own
    /// refresh from the same Vault state.
    mcp_refresh_gates: McpRefreshGates,
}

/// The process-local single-flight gates one credential slot may hold.
type McpRefreshGates =
    std::sync::Mutex<std::collections::BTreeMap<(Id, Option<Id>), Arc<tokio::sync::Mutex<()>>>>;

pub(crate) use neha_ssh::SshSecret;

impl neha_ssh::SshCredentialStore for Secrets {
    fn ssh_credential<'a>(
        &'a self,
        computer: Id,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SshSecret>, String>> + Send + 'a>> {
        Box::pin(async move {
            Secrets::ssh_credential(self, computer)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// Crash-durability policy for Space master-key file creation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecretDurability {
    /// Production durability: `sync_all()` newly written key files.
    #[default]
    Durable,
    /// Skips `sync_all()` for disposable test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    Fast,
}

impl Secrets {
    /// Loads the master key and binds this handle to one Space database.
    ///
    /// The caller supplies the database's persistent `space_scope`; the secret
    /// layer never derives it from a path or a Hosting configuration.
    pub async fn load(
        home: &Home,
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
    ) -> Result<Self, SecretsError> {
        let deployment = DeploymentMode::from_env_lookup(|name| std::env::var_os(name))?;
        let kek = if deployment == DeploymentMode::Local {
            None
        } else {
            kek::from_env()?
        };
        Self::load_with_kek(home, store, space_scope, deployment, kek).await
    }

    /// Loads the master key with an explicitly resolved deployment mode and
    /// optional envelope provider, without reading environment variables.
    pub async fn load_with_kek(
        home: &Home,
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
        deployment: DeploymentMode,
        kek: Option<Arc<dyn KekProvider>>,
    ) -> Result<Self, SecretsError> {
        Self::load_with_kek_and_durability(
            home,
            store,
            space_scope,
            deployment,
            kek,
            SecretDurability::Durable,
        )
        .await
    }

    /// Loads the master key for a disposable test Space without calling
    /// `sync_all()` on master-key creation.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn load_fast_for_test(
        home: &Home,
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
    ) -> Result<Self, SecretsError> {
        Self::load_with_kek_and_durability(
            home,
            store,
            space_scope,
            DeploymentMode::Local,
            None,
            SecretDurability::Fast,
        )
        .await
    }

    /// Loads the master key with explicit deployment, KEK, and durability settings.
    pub async fn load_with_kek_and_durability(
        home: &Home,
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
        deployment: DeploymentMode,
        kek: Option<Arc<dyn KekProvider>>,
        durability: SecretDurability,
    ) -> Result<Self, SecretsError> {
        let kek = if deployment == DeploymentMode::Local {
            None
        } else {
            kek
        };
        let key = if let Some(kek) = kek {
            load_enveloped_master_key(home, store.as_ref(), &space_scope, kek.as_ref()).await?
        } else {
            Self::load_master_key(home, store.as_ref(), durability).await?
        };
        Self::from_key(store, space_scope, key)
    }

    async fn load_master_key(
        home: &Home,
        store: &dyn neha_record_sql::store::RecordBackend,
        durability: SecretDurability,
    ) -> Result<[u8; KEY_BYTES], SecretsError> {
        let directory = home.root().join("secrets");
        let master_key = directory.join("master.key");
        if !master_key.exists() && store.has_encrypted_rows().await? {
            return Err(SecretsError::MissingMasterKey);
        }
        let key = load_or_create_master_key(&master_key, durability)?;
        Ok(key)
    }

    fn from_key(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
        key: [u8; KEY_BYTES],
    ) -> Result<Self, SecretsError> {
        if space_scope.is_empty() || space_scope.contains('\0') {
            return Err(SecretsError::Corrupt);
        }

        Ok(Self {
            key,
            space_scope,
            store,
            mcp_refresh_gates: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        })
    }

    /// Builds a secret store with an explicit master key for AAD contracts.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn with_key_for_test(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        space_scope: String,
        key: [u8; KEY_BYTES],
    ) -> Result<Self, SecretsError> {
        Self::from_key(store, space_scope, key)
    }

    /// Opens a secret store for a test that owns its Home.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn for_test(home: &Home) -> Result<Self, SecretsError> {
        let store = Arc::new(Store::open_fast_for_test(home).await?);
        let scope = store.space_scope().to_owned();
        Self::load_fast_for_test(home, store.backend(), scope).await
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

    /// Seals a Provider's API key into an atomic [`SecretWrite`] for [`neha_record_sql::store::AppendRequest`].
    pub fn seal_provider_key_write(
        &self,
        provider: Id,
        api_key: &str,
    ) -> Result<SecretWrite, SecretsError> {
        let name = provider_name(provider);
        let ciphertext = self.seal_named(&name, api_key.as_bytes())?;
        Ok(SecretWrite::Upsert { name, ciphertext })
    }

    /// Builds an atomic [`SecretWrite`] that deletes one Provider's API key.
    pub fn delete_provider_key_write(&self, provider: Id) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: provider_name(provider),
        })
    }

    /// Seals one static MCP bearer token, and removes any OAuth credential.
    ///
    /// A static token and an OAuth envelope never share a live slot: the two
    /// occupy different rows so a reader that predates the OAuth envelope
    /// cannot mistake it for a bearer token. Writing one therefore removes the
    /// other in the same append.
    pub fn seal_static_mcp_credential_writes(
        &self,
        server: Id,
        user: Option<Id>,
        credential: &str,
    ) -> Result<Vec<SecretWrite>, SecretsError> {
        let name = mcp_name(server, user);
        let ciphertext = self.seal_named(&name, credential.as_bytes())?;
        Ok(vec![
            SecretWrite::Upsert { name, ciphertext },
            SecretWrite::Delete {
                name: mcp_oauth_token_name(server, user),
            },
        ])
    }

    /// Seals one OAuth envelope, and removes any static bearer token.
    ///
    /// The envelope lives in its own row, so a reader of the previous release
    /// finds no static credential for the server and sends no request instead
    /// of forwarding the JSON (and its refresh token) as a bearer.
    pub fn seal_oauth_mcp_credential_writes(
        &self,
        server: Id,
        user: Option<Id>,
        credential: &StoredMcpCredential,
    ) -> Result<Vec<SecretWrite>, SecretsError> {
        let name = mcp_oauth_token_name(server, user);
        let ciphertext = self.seal_named(&name, credential.encode().as_bytes())?;
        Ok(vec![
            SecretWrite::Upsert { name, ciphertext },
            SecretWrite::Delete {
                name: mcp_name(server, user),
            },
        ])
    }

    /// Builds the writes that remove both credential kinds for one slot.
    pub fn delete_mcp_credential_writes(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Vec<SecretWrite>, SecretsError> {
        Ok(vec![
            SecretWrite::Delete {
                name: mcp_name(server, user),
            },
            SecretWrite::Delete {
                name: mcp_oauth_token_name(server, user),
            },
        ])
    }

    /// Seals one static Bot credential into an atomic [`SecretWrite`].
    ///
    /// A Bot credential is always a static bearer token in its own slot
    /// (`mcp:{server}:bot-{bot}`); it never shares a row with a User's
    /// credential and never holds an OAuth envelope.
    pub fn seal_bot_mcp_credential_write(
        &self,
        server: Id,
        bot: Id,
        credential: &str,
    ) -> Result<SecretWrite, SecretsError> {
        let name = mcp_bot_name(server, bot);
        let ciphertext = self.seal_named(&name, credential.as_bytes())?;
        Ok(SecretWrite::Upsert { name, ciphertext })
    }

    /// Builds an atomic [`SecretWrite`] that deletes one Bot's credential.
    pub fn delete_bot_mcp_credential_write(
        &self,
        server: Id,
        bot: Id,
    ) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: mcp_bot_name(server, bot),
        })
    }

    /// Builds an atomic [`SecretWrite`] that deletes every credential slot of one MCP server.
    pub fn delete_mcp_server_write(&self, server: Id) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::DeletePrefix {
            prefix: format!("mcp:{server}:"),
        })
    }

    /// Seals one preconfigured OAuth client secret into an atomic [`SecretWrite`].
    ///
    /// `user` is `None` for the server-level client (`mcp:{server}:oauth-client`)
    /// and `Some(user)` for a member's personal override
    /// (`mcp:{server}:oauth-client-{user}`). Removing the server (or the package
    /// that brought it) deletes either slot with every user token in the same
    /// `delete_mcp_server_write` prefix deletion.
    pub fn seal_mcp_oauth_client_write(
        &self,
        server: Id,
        user: Option<Id>,
        client_id: &str,
        auth_method: OAuthTokenAuthMethod,
        client_secret: &str,
    ) -> Result<SecretWrite, SecretsError> {
        let name = mcp_oauth_client_name(server, user);
        let value = OAuthClientSecret {
            v: 1,
            client_id: client_id.to_owned(),
            auth_method,
            secret: client_secret.to_owned(),
        };
        let ciphertext = self.seal_named(&name, value.encode().as_bytes())?;
        Ok(SecretWrite::Upsert { name, ciphertext })
    }

    /// Builds an atomic [`SecretWrite`] that deletes one OAuth client secret.
    pub fn delete_mcp_oauth_client_write(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: mcp_oauth_client_name(server, user),
        })
    }

    /// Builds the writes that drop OAuth credentials issued to a server's
    /// Space-level configured client.
    ///
    /// Every candidate slot (the Space slot and each member's slot) is read:
    /// only an OAuth envelope whose `client_source` is
    /// [`OAuthClientSource::Space`] is deleted. A member's personal override
    /// credential, a Deployment client's credential, a dynamically registered
    /// credential, and a static bearer token all stay untouched. The caller
    /// holds the library lock so no sign-in can land between the read and the
    /// append.
    pub(crate) async fn space_oauth_credential_writes(
        &self,
        server: Id,
        users: &[Id],
    ) -> Result<Vec<SecretWrite>, SecretsError> {
        let mut writes = Vec::new();
        for slot in std::iter::once(None).chain(users.iter().copied().map(Some)) {
            let stored = match self.stored_mcp_credential_slot(server, slot).await {
                Ok(stored) => stored,
                // One member's damaged token slot must not block an Admin from
                // rotating or clearing the Space client for everyone else.
                Err(SecretsError::Corrupt) => continue,
                Err(error) => return Err(error),
            };
            if let Some((StoredMcpCredential::OAuth(credential), _)) = stored
                && credential.client_source == OAuthClientSource::Space
            {
                writes.push(SecretWrite::Delete {
                    name: mcp_oauth_token_name(server, slot),
                });
            }
        }
        Ok(writes)
    }

    /// Builds an atomic [`SecretWrite`] that deletes one Hosted Computer's Worker token.
    pub fn delete_worker_token_write(&self, computer: Id) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: worker_name(computer),
        })
    }

    /// Seals a Provider's API key in the database.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_provider_key(
        &self,
        provider: Id,
        api_key: &str,
    ) -> Result<(), SecretsError> {
        let name = provider_name(provider);
        let sealed = self.seal_named(&name, api_key.as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        Ok(())
    }

    /// Opens a Provider's API key.
    pub async fn provider_key(&self, provider: Id) -> Result<String, SecretsError> {
        let name = provider_name(provider);
        let sealed = self
            .store
            .secret(&name)
            .await?
            .ok_or(SecretsError::NotFound)?;
        let plain = self.open_named(&name, &sealed)?;
        String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)
    }

    /// Seals a scope's web search API key into an atomic [`SecretWrite`].
    ///
    /// `user` is `None` for the Space's key and `Some(user)` for that User's
    /// personal key. The key never enters the record, an event, or a JSON
    /// configuration: `has_api_key` is derived from this row's presence.
    pub fn seal_web_search_key_write(
        &self,
        user: Option<Id>,
        api_key: &str,
    ) -> Result<SecretWrite, SecretsError> {
        let name = web_search_name(user);
        let ciphertext = self.seal_named(&name, api_key.as_bytes())?;
        Ok(SecretWrite::Upsert { name, ciphertext })
    }

    /// Builds an atomic [`SecretWrite`] that deletes one scope's web search key.
    pub fn delete_web_search_key_write(
        &self,
        user: Option<Id>,
    ) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: web_search_name(user),
        })
    }

    /// Opens a scope's web search API key.
    pub async fn web_search_key(&self, user: Option<Id>) -> Result<Option<String>, SecretsError> {
        self.get_named_secret(&web_search_name(user)).await
    }

    /// Returns whether a scope stores a web search API key, without opening it.
    ///
    /// A corrupt or undecryptable row still counts as stored: the view says a
    /// key exists and the call that needs it reports the corruption.
    pub async fn has_web_search_key(&self, user: Option<Id>) -> Result<bool, SecretsError> {
        Ok(self.store.secret(&web_search_name(user)).await?.is_some())
    }

    /// Seals one MCP server's credential for the Space or one User.
    ///
    /// A server's credential is never in the record and never reaches a
    /// Computer: only the Space reads it when it calls the server.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
        credential: &str,
    ) -> Result<(), SecretsError> {
        let name = mcp_name(server, user);
        let sealed = self.seal_named(&name, credential.as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        self.store
            .delete_secret(mcp_oauth_token_name(server, user))
            .await?;
        Ok(())
    }

    /// Removes every credential of one MCP server.
    ///
    /// A server that holds no credential is already clean. A database failure is
    /// reported: the caller's record may already say the server is gone, and
    /// hiding a credential it could not delete would leave a secret behind.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn discard_mcp_server(&self, server: Id) -> Result<(), SecretsError> {
        self.store.delete_secrets(format!("mcp:{server}:")).await?;
        Ok(())
    }

    /// Removes one MCP server's credential for the Space or one User.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn discard_mcp_credential(&self, server: Id, user: Option<Id>) {
        if let Err(error) = self.remove_mcp_credential(server, user).await {
            tracing::warn!(
                target: "neha::secrets",
                event = "secret.delete_failed",
                error = %error,
                "an MCP credential could not be removed"
            );
        }
    }

    /// Removes one MCP credential slot and reports a database failure.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn remove_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<(), SecretsError> {
        self.store.delete_secret(mcp_name(server, user)).await?;
        self.store
            .delete_secret(mcp_oauth_token_name(server, user))
            .await?;
        Ok(())
    }

    /// Opens one MCP server's credential, when one is stored.
    pub async fn mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Option<String>, SecretsError> {
        let name = mcp_name(server, user);
        let Some(sealed) = self.store.secret(&name).await? else {
            return Ok(None);
        };
        let plain = self.open_named(&name, &sealed)?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| SecretsError::Corrupt)
    }

    /// Returns whether either credential kind holds a value for one slot.
    pub async fn has_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<bool, SecretsError> {
        if self.store.secret(&mcp_name(server, user)).await?.is_some() {
            return Ok(true);
        }
        Ok(self
            .store
            .secret(&mcp_oauth_token_name(server, user))
            .await?
            .is_some())
    }

    /// Returns whether a Bot holds a credential for one MCP server.
    pub async fn has_bot_mcp_credential(&self, server: Id, bot: Id) -> Result<bool, SecretsError> {
        Ok(self
            .store
            .secret(&mcp_bot_name(server, bot))
            .await?
            .is_some())
    }

    /// Returns which of the given `(server, bot)` pairs hold a Bot credential.
    ///
    /// The lookup reads only row presence through one batched query: no
    /// ciphertext is decrypted, and a corrupt row still counts as configured.
    pub async fn bot_mcp_credentials_present(
        &self,
        pairs: &[(Id, Id)],
    ) -> Result<std::collections::HashSet<(Id, Id)>, SecretsError> {
        if pairs.is_empty() {
            return Ok(std::collections::HashSet::new());
        }
        let mut names: Vec<String> = pairs
            .iter()
            .map(|&(server, bot)| mcp_bot_name(server, bot))
            .collect();
        names.sort_unstable();
        names.dedup();
        let rows = self.store.secrets_for(&names).await?;
        Ok(pairs
            .iter()
            .copied()
            .filter(|(server, bot)| rows.contains_key(&mcp_bot_name(*server, *bot)))
            .collect())
    }

    /// Opens one Bot's static credential for one MCP server, when stored.
    pub async fn stored_bot_mcp_credential(
        &self,
        server: Id,
        bot: Id,
    ) -> Result<Option<StoredMcpCredential>, SecretsError> {
        Ok(self
            .stored_bot_mcp_credential_slot(server, bot)
            .await?
            .map(|(credential, _)| credential))
    }

    /// Opens one Bot credential together with the ciphertext it was read from.
    pub(crate) async fn stored_bot_mcp_credential_slot(
        &self,
        server: Id,
        bot: Id,
    ) -> Result<Option<(StoredMcpCredential, Vec<u8>)>, SecretsError> {
        let name = mcp_bot_name(server, bot);
        let Some(sealed) = self.store.secret(&name).await? else {
            return Ok(None);
        };
        let plain = self.open_named(&name, &sealed)?;
        let stored = String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)?;
        let credential = StoredMcpCredential::decode(&stored)?;
        // A Bot slot holds only a static bearer token; an OAuth envelope there
        // is a torn or planted value, not a credential to use.
        if !matches!(credential, StoredMcpCredential::Static(_)) {
            return Err(SecretsError::Corrupt);
        }
        Ok(Some((credential, sealed)))
    }

    /// Stores one Bot credential in a test fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_bot_mcp_credential(
        &self,
        server: Id,
        bot: Id,
        credential: &str,
    ) -> Result<(), SecretsError> {
        let name = mcp_bot_name(server, bot);
        let sealed = self.seal_named(&name, credential.as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        Ok(())
    }

    /// Opens one MCP credential slot in its versioned form.
    ///
    /// A slot that begins with `{` is the OAuth JSON envelope; every other
    /// value is the static bearer token older records stored. A slot that
    /// begins with `{` but does not decode is corrupt: it is refused rather
    /// than silently treated as a token.
    pub async fn stored_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Option<StoredMcpCredential>, SecretsError> {
        Ok(self
            .stored_mcp_credential_slot(server, user)
            .await?
            .map(|(credential, _)| credential))
    }

    /// Opens one MCP credential together with the ciphertext it was read from.
    ///
    /// A conditional write compares that ciphertext, so a rotation cannot
    /// overwrite a concurrent sign-in, replacement, or removal.
    pub(crate) async fn stored_mcp_credential_slot(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Option<(StoredMcpCredential, Vec<u8>)>, SecretsError> {
        // A static token wins when both rows somehow exist: the manual attach
        // that wrote it also removed the OAuth row, and a stale OAuth row must
        // not override the credential a person most recently supplied.
        for name in [mcp_name(server, user), mcp_oauth_token_name(server, user)] {
            let Some(sealed) = self.store.secret(&name).await? else {
                continue;
            };
            let plain = self.open_named(&name, &sealed)?;
            let stored = String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)?;
            let credential = StoredMcpCredential::decode(&stored)?;
            // Only an OAuth envelope is ever written to that row, so a static
            // value there is a torn or planted value, not a token to send.
            if name == mcp_oauth_token_name(server, user)
                && matches!(credential, StoredMcpCredential::Static(_))
            {
                return Err(SecretsError::Corrupt);
            }
            return Ok(Some((credential, sealed)));
        }
        Ok(None)
    }

    /// Replaces one MCP credential only while its row still holds `expected`.
    ///
    /// Returns `false` when another writer won: the caller then reads the
    /// current slot and uses that credential instead of reviving a stale one.
    pub(crate) async fn replace_stored_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
        expected: &[u8],
        credential: &StoredMcpCredential,
    ) -> Result<bool, SecretsError> {
        let name = mcp_credential_name(credential, server, user);
        let sealed = self.seal_named(&name, credential.encode().as_bytes())?;
        Ok(self.store.replace_secret(&name, expected, sealed).await?)
    }

    /// Writes one arbitrary value into a server's OAuth client slot.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_raw_mcp_oauth_client_secret(
        &self,
        server: Id,
        user: Option<Id>,
        value: &str,
    ) -> Result<(), SecretsError> {
        let name = mcp_oauth_client_name(server, user);
        let sealed = self.seal_named(&name, value.as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        Ok(())
    }

    /// Writes one arbitrary value into a server's OAuth token row.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_raw_mcp_oauth_credential(
        &self,
        server: Id,
        user: Option<Id>,
        value: &str,
    ) -> Result<(), SecretsError> {
        let name = mcp_oauth_token_name(server, user);
        let sealed = self.seal_named(&name, value.as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        Ok(())
    }

    /// Writes one decoded MCP credential into its slot.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_stored_mcp_credential(
        &self,
        server: Id,
        user: Option<Id>,
        credential: &StoredMcpCredential,
    ) -> Result<(), SecretsError> {
        let name = mcp_credential_name(credential, server, user);
        let sealed = self.seal_named(&name, credential.encode().as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        self.store
            .delete_secret(other_credential_name(credential, server, user))
            .await?;
        Ok(())
    }

    /// Opens one server's preconfigured OAuth client secret, when one is stored.
    pub async fn mcp_oauth_client_secret(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Result<Option<OAuthClientSecret>, SecretsError> {
        let name = mcp_oauth_client_name(server, user);
        let Some(sealed) = self.store.secret(&name).await? else {
            return Ok(None);
        };
        let plain = self.open_named(&name, &sealed)?;
        let stored = String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)?;
        OAuthClientSecret::decode(&stored).map(Some)
    }

    /// Stores one server's preconfigured OAuth client secret in a test fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_mcp_oauth_client_secret(
        &self,
        server: Id,
        user: Option<Id>,
        client_id: &str,
        auth_method: OAuthTokenAuthMethod,
        client_secret: &str,
    ) -> Result<(), SecretsError> {
        let name = mcp_oauth_client_name(server, user);
        let value = OAuthClientSecret {
            v: 1,
            client_id: client_id.to_owned(),
            auth_method,
            secret: client_secret.to_owned(),
        };
        let sealed = self.seal_named(&name, value.encode().as_bytes())?;
        self.store.put_secret(name, sealed).await?;
        Ok(())
    }

    /// Returns the one single-flight gate for a credential slot's refresh.
    ///
    /// Every caller that may rewrite the slot takes this gate. The map holds
    /// one `Arc` per live slot and is trimmed when a refresh finishes, so a
    /// long-lived Space does not accumulate one lock per credential ever seen.
    pub(crate) fn mcp_refresh_gate(
        &self,
        server: Id,
        user: Option<Id>,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self
            .mcp_refresh_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gates
            .entry((server, user))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Forgets one credential slot's refresh gate once no caller holds it.
    pub(crate) fn forget_mcp_refresh_gate(&self, server: Id, user: Option<Id>) {
        let mut gates = self
            .mcp_refresh_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A gate another caller still holds is kept: its `Arc` is stronger than
        // the map's, and dropping the map entry now would let the next caller
        // start a second flight beside that one.
        if let Some(gate) = gates.get(&(server, user))
            && Arc::strong_count(gate) == 1
        {
            gates.remove(&(server, user));
        }
    }

    /// Opens a batch of named auxiliary secrets in one database query.
    ///
    /// Absent rows are omitted from the returned map; present rows carry
    /// `Ok(plaintext)` or `Err(SecretsError)` so callers can tell an absent
    /// secret apart from a corrupt or undecryptable one.
    pub(crate) async fn open_secrets_batch(
        &self,
        names: &[String],
    ) -> Result<std::collections::HashMap<String, Result<String, SecretsError>>, SecretsError> {
        let rows = self.store.secrets_for(names).await?;
        let mut opened = std::collections::HashMap::with_capacity(rows.len());
        for (name, sealed) in rows {
            let plain = self
                .open_named(&name, &sealed)
                .and_then(|bytes| String::from_utf8(bytes).map_err(|_| SecretsError::Corrupt));
            opened.insert(name, plain);
        }
        Ok(opened)
    }

    /// Seals one named auxiliary secret for the caller to store atomically.
    pub(crate) fn seal_named_secret(
        &self,
        name: &str,
        value: &[u8],
    ) -> Result<Vec<u8>, SecretsError> {
        self.seal_named(name, value)
    }

    /// Stores one named auxiliary secret, replacing its previous value.
    ///
    /// The caller owns the name's namespace; background processes use
    /// `bg_proc:{computer_id}:{session_id}` so the launch secrets share the
    /// existing master key, KEK rotation, RLS, and SQLite-to-PostgreSQL
    /// migration instead of introducing a second encryption domain.
    pub(crate) async fn put_named_secret(
        &self,
        name: &str,
        value: &[u8],
    ) -> Result<(), SecretsError> {
        let ciphertext = self.seal_named_secret(name, value)?;
        self.store.put_secret(name.to_owned(), ciphertext).await?;
        Ok(())
    }

    /// Stores one named auxiliary secret in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn store_named_secret(&self, name: &str, value: &[u8]) -> Result<(), SecretsError> {
        self.put_named_secret(name, value).await
    }

    /// Removes one named auxiliary secret. An absent row is already clean, so
    /// a repeated cleanup of a stopped process is safe.
    pub(crate) async fn delete_named_secret(&self, name: &str) -> Result<(), SecretsError> {
        self.store.delete_secret(name.to_owned()).await?;
        Ok(())
    }

    /// Returns one named auxiliary secret, when it is stored.
    pub(crate) async fn get_named_secret(
        &self,
        name: &str,
    ) -> Result<Option<String>, SecretsError> {
        Ok(self
            .get_named_secret_slot(name)
            .await?
            .map(|(text, _)| text))
    }

    /// Returns whether one named auxiliary secret is stored, without opening it.
    #[cfg(test)]
    pub(crate) async fn has_named_secret(&self, name: &str) -> Result<bool, SecretsError> {
        Ok(self.store.secret(name).await?.is_some())
    }

    /// Returns one named auxiliary secret together with its stored ciphertext
    /// for conditional CAS replacement.
    pub(crate) async fn get_named_secret_slot(
        &self,
        name: &str,
    ) -> Result<Option<(String, Vec<u8>)>, SecretsError> {
        let Some(sealed) = self.store.secret(name).await? else {
            return Ok(None);
        };
        let plain = Zeroizing::new(self.open_named(name, &sealed)?);
        let text = std::str::from_utf8(plain.as_slice())
            .map_err(|_| SecretsError::Corrupt)?
            .to_owned();
        Ok(Some((text, sealed)))
    }

    /// Replaces one named auxiliary secret only while its row still holds
    /// `expected`. Returns `false` when another writer updated or removed it.
    pub(crate) async fn replace_named_secret(
        &self,
        name: &str,
        expected: &[u8],
        value: &[u8],
    ) -> Result<bool, SecretsError> {
        let ciphertext = self.seal_named_secret(name, value)?;
        Ok(self
            .store
            .replace_secret(name, expected, ciphertext)
            .await?)
    }

    /// Returns the VAPID signing key, creating it on first use.
    ///
    /// The insert-only first use makes concurrent calls converge on one key.
    /// A missing key is the only case that writes a new one, so rotation never
    /// silently invalidates every browser subscription.
    pub async fn vapid_private_key(&self) -> Result<[u8; VAPID_BYTES], SecretsError> {
        let name = "vapid".to_owned();
        let mut key = [0_u8; VAPID_BYTES];
        loop {
            rand::rng().fill_bytes(&mut key);
            // A VAPID key is a P-256 scalar. Reject the vanishingly rare
            // random value that is zero or above the curve order.
            if p256::SecretKey::from_slice(&key).is_ok() {
                break;
            }
        }
        let candidate = self.seal_named(&name, &key)?;
        let sealed = self.store.get_or_create_secret(name, candidate).await?;
        let plain = self.open_named("vapid", &sealed)?;
        plain.try_into().map_err(|_| SecretsError::Corrupt)
    }

    /// Returns the one token a Worker keeps, creating it on first use.
    pub async fn worker_token(&self, computer: Id) -> Result<String, SecretsError> {
        let name = worker_name(computer);
        let candidate = self.seal_named(&name, crate::identity::ticket::secret().as_bytes())?;
        let sealed = self.store.get_or_create_secret(name, candidate).await?;
        let plain = self.open_named(&worker_name(computer), &sealed)?;
        String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)
    }

    /// Seals one SSH Computer's credential into an atomic [`SecretWrite`].
    pub(crate) fn seal_ssh_credential_write(
        &self,
        computer: Id,
        secret: &SshSecret,
    ) -> Result<SecretWrite, SecretsError> {
        let name = ssh_credential_name(computer);
        let value = Zeroizing::new(serde_json::to_vec(secret).map_err(|_| SecretsError::Encrypt)?);
        let ciphertext = self.seal_named(&name, value.as_slice())?;
        Ok(SecretWrite::Upsert { name, ciphertext })
    }

    /// Builds an atomic [`SecretWrite`] that deletes one SSH Computer's credential.
    pub(crate) fn delete_ssh_credential_write(
        &self,
        computer: Id,
    ) -> Result<SecretWrite, SecretsError> {
        Ok(SecretWrite::Delete {
            name: ssh_credential_name(computer),
        })
    }

    /// Opens one SSH Computer's credential.
    ///
    /// An absent row means the Computer has no stored credential. The value is
    /// decoded only when a connection is made and is dropped right after.
    pub(crate) async fn ssh_credential(
        &self,
        computer: Id,
    ) -> Result<Option<SshSecret>, SecretsError> {
        let name = ssh_credential_name(computer);
        let Some(sealed) = self.store.secret(&name).await? else {
            return Ok(None);
        };
        let plain = Zeroizing::new(self.open_named(&name, &sealed)?);
        serde_json::from_slice(plain.as_slice())
            .map(Some)
            .map_err(|_| SecretsError::Corrupt)
    }

    /// Stores one sealed SSH credential for a test that has no command to append it.
    #[cfg(test)]
    pub(crate) async fn store_ssh_credential_for_test(
        &self,
        computer: Id,
        secret: &SshSecret,
    ) -> Result<(), SecretsError> {
        let SecretWrite::Upsert { name, ciphertext } =
            self.seal_ssh_credential_write(computer, secret)?
        else {
            return Ok(());
        };
        self.store.put_secret(name, ciphertext).await?;
        Ok(())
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
    ///
    /// The returned [`SecretString`] clears on drop; invalid UTF-8 clears the
    /// decrypted bytes before answering [`SecretsError::Corrupt`].
    pub fn open_vault_value(
        &self,
        entry: Id,
        owner: Id,
        sealed: Id,
        bytes: &[u8],
    ) -> Result<SecretString, SecretsError> {
        let plain = self.open_with_aad(bytes, &vault_aad(entry, owner, sealed))?;
        match String::from_utf8(plain) {
            Ok(value) => Ok(SecretString::from(value)),
            Err(error) => {
                let mut bytes = error.into_bytes();
                bytes.zeroize();
                Err(SecretsError::Corrupt)
            }
        }
    }

    /// Seals one auxiliary value with its Space and row name authenticated.
    pub(crate) fn seal_named(&self, name: &str, plaintext: &[u8]) -> Result<Vec<u8>, SecretsError> {
        self.seal_with_aad(plaintext, &secret_aad(&self.space_scope, name))
    }

    /// Opens one auxiliary value only for its Space and row name.
    pub(crate) fn open_named(&self, name: &str, sealed: &[u8]) -> Result<Vec<u8>, SecretsError> {
        self.open_with_aad(sealed, &secret_aad(&self.space_scope, name))
    }

    fn seal_with_aad(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
        crypto::seal(&self.key, plaintext, aad).map_err(|error| match error {
            crypto::CryptoError::Key => SecretsError::Key,
            crypto::CryptoError::Encrypt => SecretsError::Encrypt,
            crypto::CryptoError::Decrypt => SecretsError::Encrypt,
        })
    }

    fn open_with_aad(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
        if sealed.len() <= crypto::NONCE_BYTES {
            return Err(SecretsError::Corrupt);
        }
        crypto::open(&self.key, sealed, aad).map_err(|error| match error {
            crypto::CryptoError::Key => SecretsError::Key,
            crypto::CryptoError::Encrypt => SecretsError::Decrypt,
            crypto::CryptoError::Decrypt => SecretsError::Decrypt,
        })
    }
}

async fn load_enveloped_master_key(
    home: &Home,
    store: &dyn neha_record_sql::store::RecordBackend,
    space_scope: &str,
    kek: &dyn KekProvider,
) -> Result<[u8; KEY_BYTES], SecretsError> {
    let kek = kek.load()?;
    if let Some(sealed) = store.master_key(store.space_scope()).await? {
        return Ok(kek::open_master_key(&kek, space_scope, &sealed)?);
    }

    let master_key = if let Some(key) = existing_master_key(home)? {
        key
    } else {
        if store.has_encrypted_rows().await? {
            return Err(SecretsError::MissingMasterKey);
        }
        let mut key = [0_u8; KEY_BYTES];
        rand::rng().fill_bytes(&mut key);
        key
    };
    let candidate = kek::seal_master_key(&kek, space_scope, &master_key)?;
    let sealed = store
        .get_or_create_master_key(space_scope.to_owned(), candidate)
        .await?;
    Ok(kek::open_master_key(&kek, space_scope, &sealed)?)
}

pub(crate) fn existing_master_key(home: &Home) -> Result<Option<[u8; KEY_BYTES]>, SecretsError> {
    existing_master_key_at(home.root())
}

/// Reads an existing Space master key from `<space_root>/secrets/master.key`
/// without creating directories or modifying the filesystem.
pub(crate) fn existing_master_key_at(
    space_root: &Path,
) -> Result<Option<[u8; KEY_BYTES]>, SecretsError> {
    let path = space_root.join("secrets").join("master.key");
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(SecretsError::Io(error)),
    };
    bytes.try_into().map(Some).map_err(|_| SecretsError::Key)
}

/// Resolves an existing Space master key without creating directories or
/// minting keys.
///
/// - `Local` ignores KEK and reads `<local_root>/secrets/master.key`.
/// - `Standalone` and `Cluster` unwrap a KEK-sealed `space_master_keys` row
///   when both the row and a KEK are present; a wrong KEK fails closed
///   instead of silently falling back to disk.
/// - When no KEK-sealed key can be unwrapped (Standalone without KEK, or
///   before a Space first writes its KEK envelope), reads
///   `<local_root>/secrets/master.key` if `local_root` is provided, or returns
///   `Ok(None)` when `local_root` is `None` (Cluster).
pub(crate) fn resolve_read_only_master_key(
    deployment: DeploymentMode,
    space_scope: &str,
    sealed_master: Option<&[u8]>,
    kek: Option<&dyn KekProvider>,
    local_root: Option<&Path>,
) -> Result<Option<[u8; KEY_BYTES]>, SecretsError> {
    if deployment == DeploymentMode::Local {
        return local_root
            .map(existing_master_key_at)
            .transpose()
            .map(Option::flatten);
    }
    if let Some(sealed) = sealed_master
        && let Some(key) = open_enveloped_master_key_with_kek(space_scope, sealed, kek)?
    {
        return Ok(Some(key));
    }
    local_root
        .map(existing_master_key_at)
        .transpose()
        .map(Option::flatten)
}

/// Opens one connection's sealed master key with an explicitly provided
/// deployment KEK.
///
/// A Standalone deployment without a KEK stores the master key on local disk,
/// so the caller falls back to [`existing_master_key_at`] when this answers
/// `None`.
pub(crate) fn open_enveloped_master_key_with_kek(
    space_scope: &str,
    sealed: &[u8],
    kek: Option<&dyn KekProvider>,
) -> Result<Option<[u8; KEY_BYTES]>, SecretsError> {
    let Some(kek) = kek else {
        return Ok(None);
    };
    let key = kek.load()?;
    Ok(Some(kek::open_master_key(&key, space_scope, sealed)?))
}

/// Opens one named auxiliary secret with an already-unsealed master key.
pub(crate) fn open_auxiliary_secret(
    space_scope: &str,
    key: &[u8; KEY_BYTES],
    name: &str,
    sealed: &[u8],
) -> Result<String, SecretsError> {
    if sealed.len() <= crypto::NONCE_BYTES {
        return Err(SecretsError::Corrupt);
    }
    let plain =
        crypto::open(key, sealed, &secret_aad(space_scope, name)).map_err(|error| match error {
            crypto::CryptoError::Key => SecretsError::Key,
            crypto::CryptoError::Encrypt => SecretsError::Decrypt,
            crypto::CryptoError::Decrypt => SecretsError::Decrypt,
        })?;
    String::from_utf8(plain).map_err(|_| SecretsError::Corrupt)
}

/// Opens one named auxiliary secret without creating a master key or reading
/// environment variables.
///
/// Hosting reads a channel token while a Space is passivated: the read must
/// not activate the Space, migrate anything, or mint a key. Returns `Ok(None)`
/// when the secret row does not exist, and `Err(SecretsError::MissingMasterKey)`
/// when the row exists but no master key can be resolved.
pub async fn open_secret_read_only_with_kek(
    home: &Home,
    store: Arc<dyn neha_record_sql::store::RecordBackend>,
    name: &str,
    deployment: DeploymentMode,
    kek: Option<&dyn KekProvider>,
) -> Result<Option<String>, SecretsError> {
    open_secret_read_only_at(home.root(), store, name, deployment, kek).await
}

pub(crate) async fn open_secret_read_only_at(
    local_root: &Path,
    store: Arc<dyn neha_record_sql::store::RecordBackend>,
    name: &str,
    deployment: DeploymentMode,
    kek: Option<&dyn KekProvider>,
) -> Result<Option<String>, SecretsError> {
    let Some(sealed) = store.secret(name).await? else {
        return Ok(None);
    };
    let scope = store.space_scope().to_owned();
    let sealed_master = if deployment == DeploymentMode::Local {
        None
    } else {
        store.master_key(&scope).await?
    };
    let key = resolve_read_only_master_key(
        deployment,
        &scope,
        sealed_master.as_deref(),
        kek,
        Some(local_root),
    )?
    .ok_or(SecretsError::MissingMasterKey)?;
    open_auxiliary_secret(&scope, &key, name, &sealed).map(Some)
}

fn secret_aad(space_scope: &str, name: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(SECRET_AAD_PREFIX.len() + space_scope.len() + name.len() + 2);
    aad.extend_from_slice(SECRET_AAD_PREFIX);
    aad.extend_from_slice(space_scope.as_bytes());
    aad.push(0);
    aad.extend_from_slice(name.as_bytes());
    aad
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

pub(crate) fn provider_name(provider: Id) -> String {
    format!("provider:{provider}")
}

pub(crate) fn web_search_name(user: Option<Id>) -> String {
    match user {
        Some(user) => format!("web-search:personal:{user}"),
        None => "web-search:space".to_owned(),
    }
}

pub(crate) fn mcp_name(server: Id, user: Option<Id>) -> String {
    match user {
        Some(user) => format!("mcp:{server}:{user}"),
        None => format!("mcp:{server}:space"),
    }
}

/// The static Bot credential slot for one server and Bot.
///
/// The `mcp:{server}:` prefix keeps the slot inside
/// [`Secrets::delete_mcp_server_write`]'s prefix deletion, so removing a server
/// or its Plugin clears every Bot credential automatically.
pub(crate) fn mcp_bot_name(server: Id, bot: Id) -> String {
    format!("mcp:{server}:bot-{bot}")
}

pub(crate) fn mcp_oauth_client_name(server: Id, user: Option<Id>) -> String {
    match user {
        Some(user) => format!("mcp:{server}:oauth-client-{user}"),
        None => format!("mcp:{server}:oauth-client"),
    }
}

/// The row one OAuth envelope occupies for a server and credential scope.
///
/// The envelope never shares the static bearer row: a reader of the previous
/// release looks only at that row, so it finds no credential to forward instead
/// of sending the envelope (and its refresh token) as a bearer.
pub(crate) fn mcp_oauth_token_name(server: Id, user: Option<Id>) -> String {
    match user {
        Some(user) => format!("mcp:{server}:oauth-token-{user}"),
        None => format!("mcp:{server}:oauth-token-space"),
    }
}

/// The row one credential kind occupies.
fn mcp_credential_name(credential: &StoredMcpCredential, server: Id, user: Option<Id>) -> String {
    match credential {
        StoredMcpCredential::Static(_) => mcp_name(server, user),
        StoredMcpCredential::OAuth(_) => mcp_oauth_token_name(server, user),
    }
}

/// The row the other credential kind occupies, so a write can remove it.
#[cfg(any(test, feature = "test-support"))]
fn other_credential_name(credential: &StoredMcpCredential, server: Id, user: Option<Id>) -> String {
    match credential {
        StoredMcpCredential::Static(_) => mcp_oauth_token_name(server, user),
        StoredMcpCredential::OAuth(_) => mcp_name(server, user),
    }
}

/// The decoded form of one MCP credential.
///
/// A static bearer token a person pasted lives in the row every record wrote
/// before OAuth; the versioned JSON envelope an OAuth sign-in wrote lives in
/// its own `oauth-token-` row so an older reader never forwards it.
/// [`Secrets::stored_mcp_credential`] selects whichever kind this Space holds.
#[derive(Clone, PartialEq, Eq)]
pub enum StoredMcpCredential {
    /// A manually supplied bearer token, sent unchanged.
    Static(String),
    /// A token pair an authorization server issued, refreshed as needed.
    OAuth(OAuthCredential),
}

impl StoredMcpCredential {
    /// Decodes one stored slot value.
    ///
    /// # Errors
    ///
    /// Returns [`SecretsError::Corrupt`] when the value begins with `{` but is
    /// not a supported OAuth envelope. Such a value is never treated as a
    /// static token: a corrupted envelope must fail loudly instead of sending
    /// JSON as a bearer credential.
    pub fn decode(stored: &str) -> Result<Self, SecretsError> {
        if stored.starts_with('{') {
            let credential: OAuthCredential =
                serde_json::from_str(stored).map_err(|_| SecretsError::Corrupt)?;
            credential.validate()?;
            return Ok(Self::OAuth(credential));
        }
        Ok(Self::Static(stored.to_owned()))
    }

    /// Encodes one credential for its slot.
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Static(token) => token.clone(),
            // The envelope is one compact JSON object; a serialization failure
            // is impossible for this structure.
            Self::OAuth(credential) => {
                serde_json::to_string(credential).expect("an OAuth credential serializes")
            }
        }
    }

    /// Returns the bearer token an MCP request carries.
    #[must_use]
    pub fn bearer(&self) -> &str {
        match self {
            Self::Static(token) => token,
            Self::OAuth(credential) => &credential.access_token,
        }
    }

    /// Returns the OAuth envelope, when this is one.
    #[must_use]
    pub fn oauth(&self) -> Option<&OAuthCredential> {
        match self {
            Self::Static(_) => None,
            Self::OAuth(credential) => Some(credential),
        }
    }

    /// Returns every secret string the slot holds, for scrubbing.
    #[must_use]
    pub fn secret_values(&self) -> Vec<String> {
        match self {
            Self::Static(token) => vec![token.clone()],
            Self::OAuth(credential) => credential.secret_values(),
        }
    }
}

impl std::fmt::Debug for StoredMcpCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Static(_) => formatter.write_str("StoredMcpCredential::Static(<redacted>)"),
            Self::OAuth(credential) => formatter
                .debug_tuple("StoredMcpCredential::OAuth")
                .field(credential)
                .finish(),
        }
    }
}

/// Where one envelope's OAuth client came from.
pub use neha_mcp::oauth::OAuthClientSource;

/// The preconfigured OAuth client secret and the identity it belongs to.
///
/// The identity travel with the secret so a refresh can prove the secret was
/// issued for the client its envelope names. Changing the client without
/// changing this row would otherwise send the new secret under the old id.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthClientSecret {
    /// The envelope version. Only `1` is written or read.
    pub v: u8,
    /// The client identifier this secret authenticates.
    pub client_id: String,
    /// How the client presents the secret.
    pub auth_method: OAuthTokenAuthMethod,
    /// The secret itself.
    pub secret: String,
}

impl OAuthClientSecret {
    /// Encodes one client secret for its slot.
    #[must_use]
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("an OAuth client secret serializes")
    }

    /// Decodes one slot value.
    ///
    /// # Errors
    ///
    /// Returns [`SecretsError::Corrupt`] for a value this build cannot read.
    pub fn decode(stored: &str) -> Result<Self, SecretsError> {
        let value: Self = serde_json::from_str(stored).map_err(|_| SecretsError::Corrupt)?;
        if value.v != 1
            || value.client_id.is_empty()
            || value.secret.is_empty()
            || !value.auth_method.presents_secret()
        {
            return Err(SecretsError::Corrupt);
        }
        Ok(value)
    }
}

impl std::fmt::Debug for OAuthClientSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthClientSecret")
            .field("v", &self.v)
            .field("client_id", &self.client_id)
            .field("auth_method", &self.auth_method)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// The versioned OAuth credential one sign-in stores.
///
/// The envelope carries everything a refresh needs, so a later call does not
/// have to rediscover the authorization server: the token endpoint, the client
/// identifier and authentication method, and the RFC 8707 resource the token is
/// bound to. The supporting secret (`client_secret`) stays in its own
/// `mcp:{server}:oauth-client` slot and is never copied here.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthCredential {
    /// The envelope version. Only `1` is written or read.
    pub v: u8,
    /// The sign-in this credential descends from.
    ///
    /// A refresh rotation keeps it. A new sign-in, a static replacement, or a
    /// credential for another mailbox gets a new value, so a late 401 can tell
    /// an automatic rotation from a different authorization.
    #[serde(default = "default_authorization")]
    pub authorization: Id,
    /// Where the client this envelope was issued to came from.
    #[serde(default = "default_client_source")]
    pub client_source: OAuthClientSource,
    /// The bearer token a request carries.
    pub access_token: String,
    /// The refresh token, when the authorization server issued one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds after which the access token is considered expired.
    ///
    /// Absent means the authorization server named no lifetime; the token is
    /// then refreshed only after it is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// The token endpoint a refresh posts to.
    pub token_endpoint: String,
    /// The OAuth client identifier this credential was issued to.
    pub client_id: String,
    /// The RFC 8707 resource the token is bound to: the canonical MCP URL.
    pub resource: String,
    /// Whether a request to the authorization server carries `resource`.
    ///
    /// A standard MCP authorization server requires it. A provider known to
    /// reject the parameter keeps the flag false across refreshes, so a token
    /// request repeats the exchange its sign-in used.
    #[serde(default = "default_send_resource")]
    pub send_resource: bool,
    /// The scope the authorization server granted, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// How the client authenticates at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
    /// Whether the authorization server definitively refused a refresh.
    ///
    /// `invalid_grant` and `unauthorized_client` are terminal: retrying the same
    /// refresh token cannot succeed until a person signs in again, so a later
    /// call reports `auth_required` without contacting the token endpoint.
    #[serde(default)]
    pub refresh_failed: bool,
}

impl OAuthCredential {
    /// Checks the envelope is one this build reads.
    fn validate(&self) -> Result<(), SecretsError> {
        if self.v != 1
            || self.access_token.is_empty()
            || self.token_endpoint.is_empty()
            || self.client_id.is_empty()
            || self.resource.is_empty()
        {
            return Err(SecretsError::Corrupt);
        }

        Ok(())
    }

    /// Returns whether the access token has reached its refresh window.
    ///
    /// A token is refreshed proactively within `skew_seconds` of `expires_at`,
    /// so a request never carries a token that expires while it travels.
    #[must_use]
    pub fn needs_refresh(&self, now: i64, skew_seconds: i64) -> bool {
        self.refresh_token.is_some()
            && self
                .expires_at
                .is_some_and(|expires_at| now >= expires_at.saturating_sub(skew_seconds))
    }

    /// Returns every secret string this credential holds, for scrubbing.
    #[must_use]
    pub fn secret_values(&self) -> Vec<String> {
        let mut values = vec![self.access_token.clone()];
        if let Some(refresh_token) = &self.refresh_token {
            values.push(refresh_token.clone());
        }
        values
    }
}

impl std::fmt::Debug for OAuthCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthCredential")
            .field("v", &self.v)
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .field("token_endpoint", &self.token_endpoint)
            .field("client_id", &self.client_id)
            .field("resource", &self.resource)
            .field("send_resource", &self.send_resource)
            .field("scope", &self.scope)
            .field("auth_method", &self.auth_method)
            .field("refresh_failed", &self.refresh_failed)
            .finish()
    }
}

/// A fresh authorization identifier for an envelope written without one.
fn default_authorization() -> Id {
    Id::new()
}

/// An envelope written without a client source was dynamically registered.
fn default_client_source() -> OAuthClientSource {
    OAuthClientSource::Dynamic
}

/// The default of [`OAuthCredential::send_resource`]: the RFC 8707 parameter
/// travels unless a preconfigured client turns it off.
const fn default_send_resource() -> bool {
    true
}

fn worker_name(computer: Id) -> String {
    format!("worker:{computer}")
}

fn ssh_credential_name(computer: Id) -> String {
    format!("ssh:{computer}")
}

fn load_or_create_master_key(
    path: &PathBuf,
    durability: SecretDurability,
) -> Result<[u8; KEY_BYTES], SecretsError> {
    if path.exists() {
        let bytes = fs::read(path)?;
        return bytes.try_into().map_err(|_| SecretsError::Key);
    }

    let mut key = [0_u8; KEY_BYTES];
    rand::rng().fill_bytes(&mut key);
    write_private(path, &key, durability)?;

    Ok(key)
}

fn write_private(
    path: &PathBuf,
    bytes: &[u8],
    durability: SecretDurability,
) -> Result<(), SecretsError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    // Syncing the writable handle is what makes this durable on Windows too:
    // FlushFileBuffers needs write access, and a reopened read-only handle
    // cannot provide it.
    if durability == SecretDurability::Durable {
        file.sync_all()?;
    }

    Ok(())
}

/// A credential cannot be sealed, opened, or stored.
#[derive(Debug, Error)]
pub enum SecretsError {
    /// The secrets directory cannot be read or written.
    #[error("cannot use the secrets directory: {0}")]
    Io(#[from] std::io::Error),
    /// The cipher cannot use the key.
    #[error("the master key is not usable")]
    Key,
    /// Sealing failed.
    #[error("cannot seal the credential")]
    Encrypt,
    /// Opening failed, most likely because the key, scope, or row name changed.
    #[error("cannot open the credential")]
    Decrypt,
    /// The deployment configuration is invalid.
    #[error("the deployment configuration is invalid: {0}")]
    Config(#[from] crate::config::ConfigError),
    /// A deployment KEK cannot be read or cannot open the master key.
    #[error(transparent)]
    Kek(#[from] neha_crypto::kek::KekError),
    /// A stored value does not decode.
    #[error("the stored credential is corrupt")]
    Corrupt,
    /// The backing store could not be read or written.
    #[error("cannot use the credential store: {0}")]
    Store(String),
    /// No row exists for the requested credential.
    #[error("the credential is not present")]
    NotFound,
    /// Encrypted rows exist but their master key is absent.
    #[error("the Space has encrypted values but no master key")]
    MissingMasterKey,
    /// The database cannot store or return the credential.
    #[error("cannot use the credential database: {0}")]
    Database(#[from] neha_record_sql::store::StoreError),
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;

    use neha::record::OAuthTokenAuthMethod;

    use super::{
        OAuthCredential, Secrets, SecretsError, SshSecret, StoredMcpCredential,
        open_secret_read_only_with_kek,
    };
    use crate::config::DeploymentMode;
    use crate::home::Home;
    use neha_crypto::kek::{EnvKek, KekProvider, open_master_key};
    use neha_record_sql::store::SecretWrite;
    #[cfg(any(test, feature = "test-support"))]
    use neha_record_sql::store::Store;

    #[tokio::test]
    async fn a_provider_key_survives_reopening_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let provider = Id::new();
        Secrets::for_test(&home)
            .await
            .unwrap()
            .store_provider_key(provider, "sk-secret")
            .await
            .unwrap();

        let opened = Secrets::for_test(&home)
            .await
            .unwrap()
            .provider_key(provider)
            .await
            .unwrap();

        assert_eq!(opened, "sk-secret");
    }

    #[tokio::test]
    async fn kek_migration_keeps_existing_credentials_and_reopens_without_the_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let scope = store.space_scope().to_owned();
        let original = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope.clone(),
            DeploymentMode::Standalone,
            None,
        )
        .await
        .unwrap();
        let provider = Id::new();
        original
            .store_provider_key(provider, "existing-provider-key")
            .await
            .unwrap();
        let entry = Id::new();
        let owner = Id::new();
        let generation = Id::new();
        let vault = original
            .seal_vault_value(entry, owner, generation, "existing-vault-value")
            .unwrap();
        assert!(store.master_key().await.unwrap().is_none());

        let kek = Arc::new(EnvKek::from_bytes([5_u8; 32]));
        let migrated = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope.clone(),
            DeploymentMode::Standalone,
            Some(kek.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            migrated.provider_key(provider).await.unwrap(),
            "existing-provider-key"
        );
        assert_eq!(
            migrated
                .open_vault_value(entry, owner, generation, &vault)
                .unwrap(),
            "existing-vault-value"
        );
        assert!(store.master_key().await.unwrap().is_some());
        std::fs::remove_file(home.root().join("secrets/master.key")).unwrap();

        let reopened = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope,
            DeploymentMode::Standalone,
            Some(kek),
        )
        .await
        .unwrap();
        assert_eq!(
            reopened.provider_key(provider).await.unwrap(),
            "existing-provider-key"
        );
        assert_eq!(
            reopened
                .open_vault_value(entry, owner, generation, &vault)
                .unwrap(),
            "existing-vault-value"
        );
    }

    #[tokio::test]
    async fn master_key_rows_reject_cross_space_substitution_and_tampering() {
        let first_dir = tempfile::tempdir().unwrap();
        let first_home = Home::open(first_dir.path()).unwrap();
        let first_store = Arc::new(Store::open(&first_home).await.unwrap());
        let first_scope = first_store.space_scope().to_owned();
        let kek = Arc::new(EnvKek::from_bytes([6_u8; 32]));
        Secrets::load_with_kek(
            &first_home,
            first_store.backend(),
            first_scope.clone(),
            DeploymentMode::Standalone,
            Some(kek.clone()),
        )
        .await
        .unwrap();

        let second_dir = tempfile::tempdir().unwrap();
        let second_home = Home::open(second_dir.path()).unwrap();
        let second_store = Arc::new(Store::open(&second_home).await.unwrap());
        let second_scope = second_store.space_scope().to_owned();
        Secrets::load_with_kek(
            &second_home,
            second_store.backend(),
            second_scope.clone(),
            DeploymentMode::Standalone,
            Some(kek.clone()),
        )
        .await
        .unwrap();
        let first_sealed = first_store.master_key().await.unwrap().unwrap();
        let second_sealed = second_store.master_key().await.unwrap().unwrap();
        assert_ne!(
            open_master_key(&[6_u8; 32], &first_scope, &first_sealed).unwrap(),
            open_master_key(&[6_u8; 32], &second_scope, &second_sealed).unwrap()
        );
        let second_database =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", second_home.db_path().display()))
                .await
                .unwrap();
        sqlx::query("UPDATE space_master_keys SET ciphertext = ? WHERE space_id = ?")
            .bind(&first_sealed)
            .bind(&second_scope)
            .execute(&second_database)
            .await
            .unwrap();
        second_database.close().await;
        assert!(matches!(
            Secrets::load_with_kek(
                &second_home,
                second_store.backend(),
                second_scope,
                DeploymentMode::Standalone,
                Some(kek.clone()),
            )
            .await,
            Err(SecretsError::Kek(_))
        ));

        let mut tampered = first_sealed;
        *tampered.last_mut().unwrap() ^= 1;
        let first_database =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", first_home.db_path().display()))
                .await
                .unwrap();
        sqlx::query("UPDATE space_master_keys SET ciphertext = ? WHERE space_id = ?")
            .bind(tampered)
            .bind(&first_scope)
            .execute(&first_database)
            .await
            .unwrap();
        first_database.close().await;
        assert!(matches!(
            Secrets::load_with_kek(
                &first_home,
                first_store.backend(),
                first_scope,
                DeploymentMode::Standalone,
                Some(kek),
            )
            .await,
            Err(SecretsError::Kek(_))
        ));
    }

    #[tokio::test]
    async fn swapping_secret_rows_makes_both_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let first = Id::new();
        let second = Id::new();
        secrets
            .store_provider_key(first, "first-key")
            .await
            .unwrap();
        secrets
            .store_provider_key(second, "second-key")
            .await
            .unwrap();
        let connection =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", home.db_path().display()))
                .await
                .unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("UPDATE space_secrets SET name = 'swapping' WHERE name = ?")
            .bind(format!("provider:{first}"))
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("UPDATE space_secrets SET name = ? WHERE name = ?")
            .bind(format!("provider:{first}"))
            .bind(format!("provider:{second}"))
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("UPDATE space_secrets SET name = ? WHERE name = 'swapping'")
            .bind(format!("provider:{second}"))
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        connection.close().await;

        assert!(matches!(
            secrets.provider_key(first).await,
            Err(SecretsError::Decrypt)
        ));
        assert!(matches!(
            secrets.provider_key(second).await,
            Err(SecretsError::Decrypt)
        ));
    }

    #[tokio::test]
    async fn a_ciphertext_copied_to_another_space_cannot_be_opened() {
        let first_dir = tempfile::tempdir().unwrap();
        let first_home = Home::open(first_dir.path()).unwrap();
        let first = Secrets::for_test(&first_home).await.unwrap();
        let provider = Id::new();
        first
            .store_provider_key(provider, "first-space-key")
            .await
            .unwrap();

        let second_dir = tempfile::tempdir().unwrap();
        let second_home = Home::open(second_dir.path()).unwrap();
        let mut second = Secrets::for_test(&second_home).await.unwrap();
        // Give both Spaces the same master key so only the persistent Space
        // scope can reject the copied row.
        second.key = first.key;
        let first_database =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", first_home.db_path().display()))
                .await
                .unwrap();
        let ciphertext: Vec<u8> =
            sqlx::query_scalar("SELECT ciphertext FROM space_secrets WHERE name = ?")
                .bind(format!("provider:{provider}"))
                .fetch_one(&first_database)
                .await
                .unwrap();
        first_database.close().await;
        let second_database =
            sqlx::SqlitePool::connect(&format!("sqlite://{}", second_home.db_path().display()))
                .await
                .unwrap();
        sqlx::query("INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, 0)")
            .bind(format!("provider:{provider}"))
            .bind(ciphertext)
            .execute(&second_database)
            .await
            .unwrap();
        second_database.close().await;

        assert!(matches!(
            second.provider_key(provider).await,
            Err(SecretsError::Decrypt)
        ));
    }

    #[tokio::test]
    async fn concurrent_first_uses_keep_one_worker_token() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let computer = Id::new();
        let (first, second) = tokio::join!(
            secrets.worker_token(computer),
            secrets.worker_token(computer)
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(first, second);
        assert!(!first.is_empty());
        assert!(!home.root().join("state/workers").exists());
    }

    #[tokio::test]
    async fn named_auxiliary_secrets_round_trip_and_delete_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let name = "bg_proc:computer:session";

        // An empty database reports the name as absent rather than failing, and
        // deleting it before it exists must stay a no-op.
        assert_eq!(secrets.get_named_secret(name).await.unwrap(), None);
        secrets.delete_named_secret(name).await.unwrap();

        secrets
            .put_named_secret(name, b"launch-secret")
            .await
            .unwrap();
        assert_eq!(
            secrets.get_named_secret(name).await.unwrap().as_deref(),
            Some("launch-secret")
        );
        // A reconnect may replace the launch secrets of a session it rehydrated.
        secrets.put_named_secret(name, b"rotated").await.unwrap();
        assert_eq!(
            secrets.get_named_secret(name).await.unwrap().as_deref(),
            Some("rotated")
        );

        secrets.delete_named_secret(name).await.unwrap();
        assert_eq!(secrets.get_named_secret(name).await.unwrap(), None);
        secrets.delete_named_secret(name).await.unwrap();
    }

    #[tokio::test]
    async fn a_named_secret_that_is_not_utf8_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let name = "bg_proc:computer:invalid-utf8";
        secrets
            .put_named_secret(name, &[0xff, 0xfe, 0xfd])
            .await
            .unwrap();
        let error = secrets
            .get_named_secret(name)
            .await
            .expect_err("invalid UTF-8 is corrupt");
        assert!(matches!(error, SecretsError::Corrupt), "{error:?}");
    }

    #[tokio::test]
    async fn an_ssh_credential_round_trips_without_naming_its_secret() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let computer = Id::new();
        let credential = SshSecret::PrivateKey {
            private_key: "-----BEGIN OPENSSH PRIVATE KEY-----\nsecret-key-body\n\
                          -----END OPENSSH PRIVATE KEY-----\n"
                .to_owned(),
            passphrase: Some("hunter2".to_owned()),
        };
        let debug = format!("{credential:?}");
        assert!(!debug.contains("secret-key-body"), "{debug}");
        assert!(!debug.contains("hunter2"), "{debug}");

        let SecretWrite::Upsert { name, ciphertext } = secrets
            .seal_ssh_credential_write(computer, &credential)
            .unwrap()
        else {
            panic!("an SSH credential write is an upsert");
        };
        assert_eq!(name, format!("ssh:{computer}"));
        secrets.store.put_secret(name, ciphertext).await.unwrap();
        assert_eq!(
            secrets.ssh_credential(computer).await.unwrap(),
            Some(credential)
        );

        let SecretWrite::Delete { name } = secrets.delete_ssh_credential_write(computer).unwrap()
        else {
            panic!("an SSH credential delete is a delete");
        };
        secrets.store.delete_secret(name).await.unwrap();
        assert_eq!(secrets.ssh_credential(computer).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_ssh_credential_that_cannot_decode_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let computer = Id::new();
        let name = super::ssh_credential_name(computer);

        secrets.put_named_secret(&name, b"not-json").await.unwrap();
        let error = secrets
            .ssh_credential(computer)
            .await
            .expect_err("malformed JSON is corrupt");
        assert!(matches!(error, SecretsError::Corrupt), "{error:?}");

        secrets
            .put_named_secret(&name, &[0xff, 0xfe, 0xfd])
            .await
            .unwrap();
        let error = secrets
            .ssh_credential(computer)
            .await
            .expect_err("invalid UTF-8 is corrupt");
        assert!(matches!(error, SecretsError::Corrupt), "{error:?}");
    }

    #[tokio::test]
    async fn a_missing_mcp_credential_is_absent_and_removal_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();

        assert_eq!(secrets.mcp_credential(server, None).await.unwrap(), None);
        secrets.discard_mcp_server(server).await.unwrap();
        secrets
            .store_mcp_credential(server, None, "space-token")
            .await
            .unwrap();
        secrets.discard_mcp_server(server).await.unwrap();
        assert_eq!(secrets.mcp_credential(server, None).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_static_and_an_oauth_credential_share_one_slot_without_conflation() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        secrets
            .store_mcp_credential(server, None, "static-bearer-token")
            .await
            .unwrap();
        assert_eq!(
            secrets
                .stored_mcp_credential(server, None)
                .await
                .unwrap()
                .unwrap(),
            StoredMcpCredential::Static("static-bearer-token".to_owned())
        );

        let oauth = OAuthCredential {
            v: 1,
            authorization: Id::new(),
            client_source: super::OAuthClientSource::Dynamic,
            access_token: "access-token".to_owned(),
            refresh_token: Some("refresh-token".to_owned()),
            expires_at: Some(1_900_000_000),
            token_endpoint: "https://auth.example/token".to_owned(),
            client_id: "client".to_owned(),
            resource: "https://mcp.example/mcp".to_owned(),
            send_resource: true,
            scope: Some("mail".to_owned()),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            refresh_failed: false,
        };
        secrets
            .store_stored_mcp_credential(server, None, &StoredMcpCredential::OAuth(oauth.clone()))
            .await
            .unwrap();
        let stored = secrets
            .stored_mcp_credential(server, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored, StoredMcpCredential::OAuth(oauth));
        assert_eq!(stored.bearer(), "access-token");
        assert_eq!(
            stored.secret_values(),
            vec!["access-token".to_owned(), "refresh-token".to_owned()]
        );
        // The Debug form must never print a token.
        let printed = format!("{stored:?}");
        assert!(!printed.contains("access-token"));
        assert!(!printed.contains("refresh-token"));
    }

    #[tokio::test]
    async fn a_corrupt_or_future_oauth_envelope_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        for stored in [
            "{\"v\":1",
            "{\"v\":2,\"access_token\":\"a\",\"token_endpoint\":\"https://a\",\"client_id\":\"c\",\"resource\":\"https://r\",\"auth_method\":\"none\"}",
            "{\"v\":1,\"access_token\":\"\",\"token_endpoint\":\"https://a\",\"client_id\":\"c\",\"resource\":\"https://r\",\"auth_method\":\"none\"}",
        ] {
            secrets
                .store_mcp_credential(server, None, stored)
                .await
                .unwrap();
            assert!(matches!(
                secrets.stored_mcp_credential(server, None).await,
                Err(SecretsError::Corrupt)
            ));
        }
    }

    #[tokio::test]
    async fn removing_a_server_clears_its_oauth_client_secret_too() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        secrets
            .store_mcp_credential(server, None, "token")
            .await
            .unwrap();
        secrets
            .store_mcp_oauth_client_secret(
                server,
                None,
                "client",
                OAuthTokenAuthMethod::ClientSecretBasic,
                "client-secret",
            )
            .await
            .unwrap();
        let stored = secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.client_id, "client");
        assert_eq!(stored.secret, "client-secret");

        secrets.discard_mcp_server(server).await.unwrap();
        assert_eq!(secrets.mcp_credential(server, None).await.unwrap(), None);
        assert_eq!(
            secrets.mcp_oauth_client_secret(server, None).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn a_vault_value_is_bound_to_its_entry_owner_and_generation() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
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

    #[tokio::test]
    async fn an_oauth_envelope_never_lands_in_the_static_bearer_row() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        let oauth = OAuthCredential {
            v: 1,
            authorization: Id::new(),
            client_source: super::OAuthClientSource::Dynamic,
            access_token: "access".to_owned(),
            refresh_token: Some("refresh".to_owned()),
            expires_at: None,
            token_endpoint: "https://auth.example/token".to_owned(),
            client_id: "client".to_owned(),
            resource: "https://mcp.example/mcp".to_owned(),
            send_resource: true,
            scope: None,
            auth_method: OAuthTokenAuthMethod::None,
            refresh_failed: false,
        };
        secrets
            .store_stored_mcp_credential(server, None, &StoredMcpCredential::OAuth(oauth))
            .await
            .unwrap();
        // A reader of the previous release reads only the static row. It must
        // find no value rather than the JSON envelope.
        assert_eq!(secrets.mcp_credential(server, None).await.unwrap(), None);
        assert!(matches!(
            secrets.stored_mcp_credential(server, None).await.unwrap(),
            Some(StoredMcpCredential::OAuth(_))
        ));

        // A manual token replaces the envelope and clears its row.
        secrets
            .store_mcp_credential(server, None, "static")
            .await
            .unwrap();
        assert_eq!(
            secrets.mcp_credential(server, None).await.unwrap(),
            Some("static".to_owned())
        );
        assert!(matches!(
            secrets.stored_mcp_credential(server, None).await.unwrap(),
            Some(StoredMcpCredential::Static(_))
        ));
        assert!(
            secrets
                .store
                .secret(&super::mcp_oauth_token_name(server, None))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_conditional_credential_write_refuses_a_changed_row() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        let first = OAuthCredential {
            v: 1,
            authorization: Id::new(),
            client_source: super::OAuthClientSource::Dynamic,
            access_token: "access-1".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_at: None,
            token_endpoint: "https://auth.example/token".to_owned(),
            client_id: "client".to_owned(),
            resource: "https://mcp.example/mcp".to_owned(),
            send_resource: true,
            scope: None,
            auth_method: OAuthTokenAuthMethod::None,
            refresh_failed: false,
        };
        secrets
            .store_stored_mcp_credential(server, None, &StoredMcpCredential::OAuth(first.clone()))
            .await
            .unwrap();
        let (_, sealed) = secrets
            .stored_mcp_credential_slot(server, None)
            .await
            .unwrap()
            .unwrap();
        let mut rotated = first;
        rotated.access_token = "access-2".to_owned();
        assert!(
            secrets
                .replace_stored_mcp_credential(
                    server,
                    None,
                    &sealed,
                    &StoredMcpCredential::OAuth(rotated.clone()),
                )
                .await
                .unwrap()
        );
        // The same expectation no longer matches: a concurrent writer wins.
        assert!(
            !secrets
                .replace_stored_mcp_credential(
                    server,
                    None,
                    &sealed,
                    &StoredMcpCredential::OAuth(rotated),
                )
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_different_master_key_cannot_open_a_vault_value() {
        let first = tempfile::tempdir().unwrap();
        let first_home = Home::open(first.path()).unwrap();
        let entry = Id::new();
        let owner = Id::new();
        let sealed = Id::new();
        let bytes = Secrets::for_test(&first_home)
            .await
            .unwrap()
            .seal_vault_value(entry, owner, sealed, "sk-vault-value")
            .unwrap();

        let second = tempfile::tempdir().unwrap();
        let second_home = Home::open(second.path()).unwrap();
        assert!(matches!(
            Secrets::for_test(&second_home)
                .await
                .unwrap()
                .open_vault_value(entry, owner, sealed, &bytes),
            Err(SecretsError::Decrypt)
        ));
    }

    #[tokio::test]
    async fn explicit_kek_opens_enveloped_secrets_without_env_and_local_ignores_kek() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let scope = store.space_scope().to_owned();
        let kek: Arc<dyn KekProvider> = Arc::new(EnvKek::from_bytes([0x3c_u8; 32]));

        // Local deployments never envelope even when a KEK provider is passed.
        let local = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope.clone(),
            DeploymentMode::Local,
            Some(Arc::clone(&kek)),
        )
        .await
        .unwrap();
        assert!(store.master_key().await.unwrap().is_none());
        let provider = Id::new();
        local
            .store_provider_key(provider, "local-key")
            .await
            .unwrap();
        drop(local);

        // Standalone upgrades the master key to an envelope and read-only reads
        // open the secret via the explicit KEK after master.key is removed.
        let standalone = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope,
            DeploymentMode::Standalone,
            Some(Arc::clone(&kek)),
        )
        .await
        .unwrap();
        assert!(store.master_key().await.unwrap().is_some());
        drop(standalone);
        std::fs::remove_file(home.root().join("secrets/master.key")).unwrap();

        let opened = open_secret_read_only_with_kek(
            &home,
            store.backend(),
            &super::provider_name(provider),
            DeploymentMode::Standalone,
            Some(kek.as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(opened.as_deref(), Some("local-key"));
    }

    #[tokio::test]
    async fn durable_secret_load_syncs_and_persists_the_master_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(Store::open_fast_for_test(&home).await.unwrap());
        let scope = store.space_scope().to_owned();

        let durable = Secrets::load_with_kek_and_durability(
            &home,
            store.backend(),
            scope.clone(),
            DeploymentMode::Local,
            None,
            super::SecretDurability::Durable,
        )
        .await
        .unwrap();
        let provider = Id::new();
        durable
            .store_provider_key(provider, "durable-secret")
            .await
            .unwrap();
        drop(durable);

        let reopened = Secrets::load_fast_for_test(&home, store.backend(), scope)
            .await
            .unwrap();
        assert_eq!(
            reopened.provider_key(provider).await.unwrap(),
            "durable-secret"
        );
    }

    #[test]
    fn read_only_master_key_resolution_covers_all_topologies_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let space_root = dir.path().join("space-existing");
        let missing_root = dir.path().join("space-missing");
        std::fs::create_dir_all(space_root.join("secrets")).unwrap();
        let disk_key = [0x11_u8; super::KEY_BYTES];
        std::fs::write(space_root.join("secrets/master.key"), disk_key).unwrap();

        let scope = Id::new().to_string();
        let good_kek: Arc<dyn KekProvider> = Arc::new(EnvKek::from_bytes([0x22_u8; 32]));
        let wrong_kek: Arc<dyn KekProvider> = Arc::new(EnvKek::from_bytes([0x33_u8; 32]));
        let enveloped_key = [0x44_u8; super::KEY_BYTES];
        let sealed =
            neha_crypto::kek::seal_master_key(&good_kek.load().unwrap(), &scope, &enveloped_key)
                .unwrap();

        // Local ignores KEK and sealed rows, reading disk key only.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Local,
                &scope,
                Some(&sealed),
                Some(good_kek.as_ref()),
                Some(&space_root),
            )
            .unwrap(),
            Some(disk_key)
        );

        // Standalone without KEK and without space_master_keys reads disk key.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Standalone,
                &scope,
                None,
                None,
                Some(&space_root),
            )
            .unwrap(),
            Some(disk_key)
        );

        // Missing local root stays strictly read-only and creates no directories.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Standalone,
                &scope,
                None,
                None,
                Some(&missing_root),
            )
            .unwrap(),
            None
        );
        assert!(
            !missing_root.exists(),
            "read-only master key lookup must never create directories"
        );

        // Standalone with KEK + sealed row uses the enveloped key without disk.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Standalone,
                &scope,
                Some(&sealed),
                Some(good_kek.as_ref()),
                Some(&missing_root),
            )
            .unwrap(),
            Some(enveloped_key)
        );

        // Wrong KEK with a sealed row fails closed instead of falling back to disk.
        assert!(matches!(
            super::resolve_read_only_master_key(
                DeploymentMode::Standalone,
                &scope,
                Some(&sealed),
                Some(wrong_kek.as_ref()),
                Some(&space_root),
            ),
            Err(SecretsError::Kek(_))
        ));

        // Standalone with KEK before first envelope write falls back to disk key.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Standalone,
                &scope,
                None,
                Some(good_kek.as_ref()),
                Some(&space_root),
            )
            .unwrap(),
            Some(disk_key)
        );

        // Cluster (no local_root) opens KEK-sealed rows and returns None otherwise.
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Cluster,
                &scope,
                Some(&sealed),
                Some(good_kek.as_ref()),
                None,
            )
            .unwrap(),
            Some(enveloped_key)
        );
        assert_eq!(
            super::resolve_read_only_master_key(
                DeploymentMode::Cluster,
                &scope,
                None,
                Some(good_kek.as_ref()),
                None,
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn malformed_or_truncated_master_key_returns_key_error() {
        let dir = tempfile::tempdir().unwrap();
        let secrets_dir = dir.path().join("secrets");
        std::fs::create_dir_all(&secrets_dir).unwrap();
        let key_path = secrets_dir.join("master.key");

        for bad_bytes in [&[][..], &[0x11_u8; 16][..]] {
            std::fs::write(&key_path, bad_bytes).unwrap();
            assert!(
                matches!(
                    super::existing_master_key_at(dir.path()),
                    Err(SecretsError::Key)
                ),
                "existing_master_key_at should return SecretsError::Key for {} bytes",
                bad_bytes.len()
            );
            assert!(
                matches!(
                    super::load_or_create_master_key(&key_path, super::SecretDurability::Fast),
                    Err(SecretsError::Key)
                ),
                "load_or_create_master_key should return SecretsError::Key for {} bytes",
                bad_bytes.len()
            );
        }
    }

    fn test_oauth_credential() -> OAuthCredential {
        OAuthCredential {
            v: 1,
            authorization: Id::new(),
            client_source: super::OAuthClientSource::Dynamic,
            access_token: "access-token".to_owned(),
            refresh_token: Some("refresh-token".to_owned()),
            expires_at: Some(1_900_000_000),
            token_endpoint: "https://auth.example/token".to_owned(),
            client_id: "client".to_owned(),
            resource: "https://mcp.example/mcp".to_owned(),
            send_resource: true,
            scope: Some("mail".to_owned()),
            auth_method: OAuthTokenAuthMethod::None,
            refresh_failed: false,
        }
    }

    #[tokio::test]
    async fn bot_mcp_credentials_present_reads_presence_without_decrypting() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        let bot = Id::new();
        let corrupt_bot = Id::new();

        assert!(
            secrets
                .bot_mcp_credentials_present(&[])
                .await
                .unwrap()
                .is_empty(),
            "an empty lookup asks for nothing"
        );
        secrets
            .store_bot_mcp_credential(server, bot, "bot-token")
            .await
            .unwrap();
        // A row whose ciphertext cannot be opened still counts as present:
        // the presence lookup never decrypts it.
        secrets
            .store
            .put_secret(super::mcp_bot_name(server, corrupt_bot), vec![1, 2, 3])
            .await
            .unwrap();

        let pairs = [
            (server, bot),
            (server, bot),
            (server, corrupt_bot),
            (server, Id::new()),
        ];
        let present = secrets.bot_mcp_credentials_present(&pairs).await.unwrap();
        assert_eq!(
            present,
            std::collections::HashSet::from([(server, bot), (server, corrupt_bot)])
        );
        assert!(
            secrets
                .has_bot_mcp_credential(server, corrupt_bot)
                .await
                .unwrap()
        );
        assert!(matches!(
            secrets.stored_bot_mcp_credential(server, corrupt_bot).await,
            Err(SecretsError::Corrupt)
        ));
    }

    #[tokio::test]
    async fn a_bot_slot_refuses_an_oauth_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        let bot = Id::new();
        let encoded = StoredMcpCredential::OAuth(test_oauth_credential()).encode();
        secrets
            .put_named_secret(&super::mcp_bot_name(server, bot), encoded.as_bytes())
            .await
            .unwrap();

        assert!(matches!(
            secrets.stored_bot_mcp_credential_slot(server, bot).await,
            Err(SecretsError::Corrupt)
        ));
        assert!(matches!(
            secrets.stored_bot_mcp_credential(server, bot).await,
            Err(SecretsError::Corrupt)
        ));
    }

    #[tokio::test]
    async fn a_bot_credential_ciphertext_cannot_be_moved_to_another_slot() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let server = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let user = Id::new();
        let SecretWrite::Upsert { ciphertext, .. } = secrets
            .seal_bot_mcp_credential_write(server, bot, "bot-token")
            .unwrap()
        else {
            panic!("a Bot credential write is an upsert");
        };

        // The ciphertext authenticates its row name, so copying it to another
        // Bot slot or a User slot cannot make it readable there.
        secrets
            .store
            .put_secret(super::mcp_bot_name(server, other_bot), ciphertext.clone())
            .await
            .unwrap();
        assert!(matches!(
            secrets
                .stored_bot_mcp_credential_slot(server, other_bot)
                .await,
            Err(SecretsError::Decrypt)
        ));
        secrets
            .store
            .put_secret(super::mcp_name(server, Some(user)), ciphertext)
            .await
            .unwrap();
        assert!(matches!(
            secrets.stored_mcp_credential_slot(server, Some(user)).await,
            Err(SecretsError::Decrypt)
        ));
    }
}
