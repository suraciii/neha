//! Offline Account recovery for a stopped deployment.
//!
//! A Local Account whose password is lost, or whose Authenticator no longer
//! works and who cannot sign in for another User or Operator to reset it, is
//! recovered on the deployment's own machine while the service is stopped.
//! The Host database is opened without creating it or running a migration, and
//! every credential derived from the replaced one is cleared in the same
//! transaction that writes the new credential.

use std::path::Path;

use thiserror::Error;

use super::store::{HostAccount, HostError, HostStore, OfflineRecovery};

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
        neha_space::identity::MIN_PASSWORD_BYTES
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
    Identity(#[from] neha_space::identity::IdentityError),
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
#[cfg(feature = "postgres")]
pub async fn recover_password_postgres(
    url: &str,
    identifier: &str,
    password: &str,
) -> Result<RecoveredAccount, RecoveryError> {
    let store = HostStore::open_postgres_url(url).await?;
    recover_password_in(&store, identifier, password).await
}

/// Removes one Account's Authenticator in a stopped PostgreSQL deployment.
#[cfg(feature = "postgres")]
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
    if password.len() < neha_space::identity::MIN_PASSWORD_BYTES {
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
