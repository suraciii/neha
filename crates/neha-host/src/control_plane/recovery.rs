//! Offline Account recovery for a stopped deployment.
//!
//! A Local Account whose password is lost, or whose Authenticator no longer
//! works and who cannot sign in for another User or Operator to reset it, is
//! recovered on the deployment's own machine while the service is stopped.
//! The Host database is opened without creating it or running a migration, and
//! every credential derived from the replaced one is cleared in the same
//! transaction that writes the new credential.

use std::path::Path;

use neha::time::Timestamp;
use thiserror::Error;

use super::key;
use super::store::{self, HostAccount, HostError, HostStore, OfflineRecovery};
use crate::types::{HostingError, OPERATOR_TOKEN_FILE, OPERATOR_TOKEN_TTL, SETUP_TOKEN_FILE};

/// Which setup token file a deployment uses before initial Owner setup finishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupTokenKind {
    /// Single-Space deployment (`<origin>/setup#<token>`, persisted in `host/setup-token`).
    SingleOrigin,
    /// Multi-Space deployment (`<origin>/setup`, persisted in `host/operator-token`).
    MultiSpace,
}

impl SetupTokenKind {
    /// The private file name under `<root>/host/` that holds the active token.
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::SingleOrigin => SETUP_TOKEN_FILE,
            Self::MultiSpace => OPERATOR_TOKEN_FILE,
        }
    }
}

/// The state of a deployment's initial Owner setup token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SetupTokenState {
    /// At least one Account already exists; no setup token is active.
    AlreadyInitialized,
    /// An active one-time setup token is stored and ready for `/setup`.
    Active {
        /// The raw one-time setup token.
        token: String,
        /// `true` when this call minted or replaced the token; `false` when an
        /// existing unexpired token was reused.
        rotated: bool,
    },
    /// An active unexpired token exists in the Host database, but its raw
    /// value is not present on this host and silent rotation was declined.
    ActiveElsewhere,
}

/// Ensures an uninitialized deployment has one active one-time setup token.
///
/// Reuses an existing unexpired token persisted in `<root>/host/` (or matching
/// `explicit_token`) across restarts unless `rotate` requests a fresh token.
/// When `allow_overwrite_active` is `false` and the local token file is absent
/// while another unexpired token is already active in the database, returns
/// [`SetupTokenState::ActiveElsewhere`] instead of silently invalidating it.
/// Cleans up any leftover token files once an Account exists.
pub async fn ensure_setup_token(
    store: &HostStore,
    root: &Path,
    kind: SetupTokenKind,
    explicit_token: Option<&str>,
    rotate: bool,
    allow_overwrite_active: bool,
) -> Result<SetupTokenState, HostingError> {
    let host_dir = root.join("host");
    let path = host_dir.join(kind.file_name());
    if store.has_accounts().await? {
        let _ = std::fs::remove_file(host_dir.join(OPERATOR_TOKEN_FILE));
        let _ = std::fs::remove_file(host_dir.join(SETUP_TOKEN_FILE));
        return Ok(SetupTokenState::AlreadyInitialized);
    }

    let explicit = explicit_token
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if !rotate {
        if let Some(value) = explicit {
            let hash = store::hash_token(value);
            if store.setup_ready(&hash).await.is_ok() {
                std::fs::create_dir_all(&host_dir)?;
                let _ = std::fs::remove_file(&path);
                key::write_private(&path, value.as_bytes())?;
                return Ok(SetupTokenState::Active {
                    token: value.to_owned(),
                    rotated: false,
                });
            }
        } else {
            if let Ok(existing) = std::fs::read_to_string(&path) {
                let existing = existing.trim();
                if !existing.is_empty() {
                    let existing_hash = store::hash_token(existing);
                    if store.setup_ready(&existing_hash).await.is_ok() {
                        return Ok(SetupTokenState::Active {
                            token: existing.to_owned(),
                            rotated: false,
                        });
                    }
                }
            }
            if !allow_overwrite_active && store.has_active_operator_token().await? {
                return Ok(SetupTokenState::ActiveElsewhere);
            }
        }
    }

    let token = match explicit {
        Some(value) if !rotate => value.to_owned(),
        _ => store::random_token(),
    };
    let hash = store::hash_token(&token);
    let expires = Timestamp::now().as_microseconds()
        + i64::try_from(OPERATOR_TOKEN_TTL.as_micros()).unwrap_or(86_400_000_000);
    store.create_operator_token(&hash, expires).await?;
    std::fs::create_dir_all(&host_dir)?;
    let _ = std::fs::remove_file(&path);
    key::write_private(&path, token.as_bytes())?;
    Ok(SetupTokenState::Active {
        token,
        rotated: true,
    })
}

/// Resolves or rotates the active setup token for a SQLite deployment.
pub async fn resolve_setup_token(
    data: &Path,
    kind: SetupTokenKind,
    explicit_token: Option<&str>,
    rotate: bool,
) -> Result<SetupTokenState, HostingError> {
    let store = HostStore::open_offline(data).await?;
    ensure_setup_token(&store, data, kind, explicit_token, rotate, false).await
}

/// Resolves or rotates the active setup token for a PostgreSQL deployment.
pub async fn resolve_setup_token_postgres(
    url: &str,
    data: &Path,
    kind: SetupTokenKind,
    explicit_token: Option<&str>,
    rotate: bool,
) -> Result<SetupTokenState, HostingError> {
    let store = HostStore::open_postgres_url(url).await?;
    ensure_setup_token(&store, data, kind, explicit_token, rotate, false).await
}

/// A completed credential recovery.
#[derive(Clone, Debug)]
pub struct RecoveredAccount {
    /// The Account whose credential changed.
    pub account: HostAccount,
    /// What the recovery transaction changed and cleared.
    pub recovery: OfflineRecovery,
}

/// Why an offline recovery did not change the Host database.
#[derive(Debug, Error)]
pub enum RecoveryError {
    /// The command named no sign-in identifier.
    #[error("enter the Account's username or email address")]
    MissingIdentifier,
    /// No Account matches the requested sign-in identifier.
    #[error("no Account matches {0}")]
    NoAccount(String),
    /// The new password is shorter than the Control Plane accepts.
    #[error(
        "a password is at least {} characters",
        crate::password::MIN_PASSWORD_BYTES
    )]
    PasswordTooShort,
    /// The Host database or its password hashing failed.
    #[error(transparent)]
    Host(#[from] HostError),
    /// Password hashing did not finish.
    #[error("password hashing was interrupted")]
    Interrupted,
    /// Password hashing failed.
    #[error(transparent)]
    PasswordHash(#[from] crate::password::PasswordHashError),
}

/// Replaces one Account's password in a stopped SQLite deployment.
pub async fn recover_password(
    data: &Path,
    identifier: &str,
    password: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let store = HostStore::open_offline(data).await?;
    recover_password_in(&store, identifier, password).await
}

/// Removes one Account's Authenticator in a stopped SQLite deployment.
pub async fn recover_authenticator(
    data: &Path,
    identifier: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let store = HostStore::open_offline(data).await?;
    recover_authenticator_in(&store, identifier).await
}

/// Replaces one Account's password in a stopped PostgreSQL deployment.
pub async fn recover_password_postgres(
    url: &str,
    identifier: &str,
    password: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let store = HostStore::open_postgres_url(url).await?;
    recover_password_in(&store, identifier, password).await
}

/// Removes one Account's Authenticator in a stopped PostgreSQL deployment.
pub async fn recover_authenticator_postgres(
    url: &str,
    identifier: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let store = HostStore::open_postgres_url(url).await?;
    recover_authenticator_in(&store, identifier).await
}

async fn recover_password_in(
    store: &HostStore,
    identifier: &str,
    password: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    if password.len() < crate::password::MIN_PASSWORD_BYTES {
        return Err(RecoveryError::PasswordTooShort);
    }
    let account = matching_account(store, identifier).await?;
    let password = password.to_owned();
    let password_hash =
        tokio::task::spawn_blocking(move || crate::password::hash_password(&password))
            .await
            .map_err(|_| RecoveryError::Interrupted)??;
    let recovery = store
        .recover_password_offline(account.id, &password_hash)
        .await?
        .ok_or_else(|| RecoveryError::NoAccount(identifier.trim().to_owned()))?;
    Ok(RecoveredAccount { account, recovery })
}

async fn recover_authenticator_in(
    store: &HostStore,
    identifier: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let account = matching_account(store, identifier).await?;
    let recovery = store
        .recover_authenticator_offline(account.id)
        .await?
        .ok_or_else(|| RecoveryError::NoAccount(identifier.trim().to_owned()))?;
    Ok(RecoveredAccount { account, recovery })
}

async fn matching_account(
    store: &HostStore,
    identifier: &str,
) -> Result<HostAccount, RecoveryError> {
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return Err(RecoveryError::MissingIdentifier);
    }
    store
        .account_by_identifier(identifier)
        .await?
        .ok_or_else(|| RecoveryError::NoAccount(identifier.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "postgres"))]
    #[tokio::test]
    async fn postgres_entry_points_refuse_a_build_without_postgres() {
        let url = "postgres://127.0.0.1:9/neha";
        let password = recover_password_postgres(url, "ada", "correct horse battery")
            .await
            .expect_err("no PostgreSQL backend is compiled in");
        assert!(
            matches!(password, RecoveryError::Host(HostError::UnsupportedBackend)),
            "{password}"
        );
        let authenticator = recover_authenticator_postgres(url, "ada")
            .await
            .expect_err("no PostgreSQL backend is compiled in");
        assert!(
            matches!(
                authenticator,
                RecoveryError::Host(HostError::UnsupportedBackend)
            ),
            "{authenticator}"
        );
        let setup = resolve_setup_token_postgres(
            url,
            std::path::Path::new("/nonexistent"),
            SetupTokenKind::MultiSpace,
            None,
            false,
        )
        .await
        .expect_err("no PostgreSQL backend is compiled in");
        assert!(
            matches!(setup, HostingError::Host(HostError::UnsupportedBackend)),
            "{setup}"
        );
    }

    #[tokio::test]
    async fn ensure_setup_token_reuses_explicit_and_refuses_silent_overwrite_elsewhere() {
        let dir_a = tempfile::tempdir().expect("dir_a");
        let dir_b = tempfile::tempdir().expect("dir_b");
        let store = HostStore::open(dir_a.path()).await.expect("open store");

        // Explicit token mints on first call, then reuses without rotation on second.
        let first = ensure_setup_token(
            &store,
            dir_a.path(),
            SetupTokenKind::MultiSpace,
            Some("explicit-cluster-token"),
            false,
            false,
        )
        .await
        .expect("explicit mint");
        assert_eq!(
            first,
            SetupTokenState::Active {
                token: "explicit-cluster-token".to_owned(),
                rotated: true,
            }
        );
        let second = ensure_setup_token(
            &store,
            dir_b.path(),
            SetupTokenKind::MultiSpace,
            Some("explicit-cluster-token"),
            false,
            false,
        )
        .await
        .expect("explicit reuse");
        assert_eq!(
            second,
            SetupTokenState::Active {
                token: "explicit-cluster-token".to_owned(),
                rotated: false,
            }
        );

        // From a host lacking the local file and without explicit token or --rotate,
        // decline silent overwrite while an active token exists in the DB.
        let dir_c = tempfile::tempdir().expect("dir_c");
        let elsewhere = ensure_setup_token(
            &store,
            dir_c.path(),
            SetupTokenKind::MultiSpace,
            None,
            false,
            false,
        )
        .await
        .expect("elsewhere check");
        assert_eq!(elsewhere, SetupTokenState::ActiveElsewhere);

        // Explicit --rotate replaces the active token and writes the private file.
        let rotated = ensure_setup_token(
            &store,
            dir_c.path(),
            SetupTokenKind::MultiSpace,
            None,
            true,
            false,
        )
        .await
        .expect("rotate");
        let SetupTokenState::Active { token, rotated } = rotated else {
            panic!("expected rotated active token");
        };
        assert!(rotated);
        assert_ne!(token, "explicit-cluster-token");
        assert_eq!(
            std::fs::read_to_string(dir_c.path().join("host/operator-token")).unwrap(),
            token
        );

        // A stale local token file on dir_a must also return ActiveElsewhere
        // instead of silently overwriting dir_c's active rotated token.
        let stale = ensure_setup_token(
            &store,
            dir_a.path(),
            SetupTokenKind::MultiSpace,
            None,
            false,
            false,
        )
        .await
        .expect("stale file check");
        assert_eq!(stale, SetupTokenState::ActiveElsewhere);
        assert!(
            store.setup_ready(&store::hash_token(&token)).await.is_ok(),
            "stale file check must not invalidate the rotated active token"
        );
    }
}
