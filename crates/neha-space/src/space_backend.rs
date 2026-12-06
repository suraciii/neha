//! Offline Space access for the hosting layer.
//!
//! SQLite keeps the database under a Space home. The hosting layer asks this
//! seam for the directory projection and restore cleanup, so it never needs to
//! know the database file name. A future PostgreSQL implementation can answer
//! the same two operations from its shared database.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use thiserror::Error;

use crate::home::Home;
use crate::identity::Identity;
use crate::state::State;
use crate::store::Store;

#[cfg(feature = "postgres")]
pub(crate) mod postgres;

/// The offline directory facts the hosting layer reconciles.
#[derive(Clone, Debug)]
pub(crate) struct OfflineDirectory {
    /// Local Account ids and the roles the Record gives them.
    pub(crate) roles: Vec<(Id, Role)>,
    /// Delegated subject to local Account id for the hosting issuer.
    pub(crate) accounts: HashMap<String, Id>,
}

/// Offline Space access failed.
#[derive(Debug, Error)]
pub(crate) enum SpaceBackendError {
    /// The Space has no local directory.
    #[error("the Space directory is unavailable")]
    DirectoryUnavailable,
    /// The Space home cannot be used.
    #[error(transparent)]
    Home(#[from] crate::home::HomeError),
    /// The Record cannot be opened or replayed.
    #[error(transparent)]
    Store(#[from] crate::store::StoreError),
    /// The Identity tables cannot be read.
    #[error(transparent)]
    Identity(#[from] crate::identity::IdentityError),
    /// A PostgreSQL transaction failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// Legacy Worker state cannot be removed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The operations hosting needs without opening a Space runtime.
pub(crate) trait SpaceBackend: Send + Sync {
    /// Returns whether one Space has a usable local directory.
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>>;

    /// Reads the roles and delegated Memberships of one cold Space.
    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>>;

    /// Counts one delegated Member's departure effects without a runtime.
    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<crate::commands::plane::DepartureImpact, SpaceBackendError>>;

    /// Clears credentials that must not survive an offline restore.
    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>>;

    /// Removes persistent Space state before the hosting row is purged.
    fn purge(&self, _space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        Box::pin(async { Ok(()) })
    }

    /// Creates a cold Space Record and its delegated Owner without a runtime.
    fn provision_cold(
        &self,
        _space_id: Id,
        _subject: &str,
        _display_name: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        Box::pin(async { Err(SpaceBackendError::DirectoryUnavailable) })
    }
}

/// The SQLite implementation of offline Space access.
#[derive(Clone, Debug)]
pub(crate) struct SqliteSpaceBackend {
    spaces_root: PathBuf,
}

impl SqliteSpaceBackend {
    /// Creates the backend for `spaces/` under a hosting root.
    pub(crate) fn new(spaces_root: PathBuf) -> Self {
        Self { spaces_root }
    }

    fn space_path(&self, space_id: Id) -> PathBuf {
        self.spaces_root.join(space_id.to_string())
    }
}

impl SpaceBackend for SqliteSpaceBackend {
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        let path = self.space_path(space_id);
        let spaces_root = self.spaces_root.clone();
        Box::pin(async move {
            let metadata = match tokio::fs::symlink_metadata(&path).await {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(SpaceBackendError::Io(error)),
            };
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Ok(false);
            }
            let Some(root) = spaces_root.parent() else {
                return Ok(false);
            };
            let root = tokio::fs::canonicalize(root)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            let spaces_root = tokio::fs::canonicalize(&spaces_root)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            let canonical = tokio::fs::canonicalize(&path)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            Ok(spaces_root.parent() == Some(root.as_path())
                && canonical == spaces_root.join(space_id.to_string()))
        })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let path = self.space_path(space_id);
        Box::pin(async move {
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    SpaceBackendError::DirectoryUnavailable
                } else {
                    SpaceBackendError::Io(error)
                }
            })?;
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Err(SpaceBackendError::DirectoryUnavailable);
            }
            let home = Home::resolve(path)?;
            let store = Store::open_with_space(&home, Some(&space_id.to_string())).await?;
            let mut state = State::default();
            store.replay(&mut state).await?;
            let roles = state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect();
            let identity = Identity::open(&home).await?;
            let accounts = identity
                .delegated_accounts(crate::server::DELEGATED_ISSUER)
                .await?;

            Ok(OfflineDirectory { roles, accounts })
        })
    }

    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<crate::commands::plane::DepartureImpact, SpaceBackendError>>
    {
        let path = self.space_path(space_id);
        let subject = subject.to_owned();
        Box::pin(async move {
            let home = Home::resolve(path)?;
            let store = Store::open_with_space(&home, Some(&space_id.to_string())).await?;
            let mut state = State::default();
            store.replay(&mut state).await?;
            let identity = Identity::open(&home).await?;
            let Some(account) = identity
                .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(crate::commands::plane::DepartureImpact::default());
            };
            Ok(crate::commands::plane::DepartureImpact::for_state(
                &state, account.id,
            ))
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        let path = self.space_path(space_id);
        Box::pin(async move {
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    SpaceBackendError::DirectoryUnavailable
                } else {
                    SpaceBackendError::Io(error)
                }
            })?;
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Err(SpaceBackendError::DirectoryUnavailable);
            }
            let home = Home::resolve(path)?;
            crate::deployment::prepare_restored_credentials(
                home.root(),
                Some(&space_id.to_string()),
            )
            .await?;
            remove_worker_tokens(home.root()).await?;
            Ok(0)
        })
    }
}

/// Removes legacy Worker token files after their database rows are gone.
async fn remove_worker_tokens(root: &Path) -> Result<(), SpaceBackendError> {
    let state = root.join("state");
    match tokio::fs::symlink_metadata(&state).await {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(crate::store::StoreError::Corrupt(
                "the restored Space Worker state is not a real directory".to_owned(),
            )
            .into());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let directory = state.join("workers");
    let metadata = match tokio::fs::symlink_metadata(&directory).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(crate::store::StoreError::Corrupt(
            "the restored Space Worker state is not a real directory".to_owned(),
        )
        .into());
    }
    let mut entries = tokio::fs::read_dir(&directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "token")
        {
            tokio::fs::remove_file(path).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{Author, EventDraft, EventKind};
    use serde_json::json;

    #[tokio::test]
    async fn offline_reads_the_record_and_delegated_memberships() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = Store::open_with_space(&home, Some(&space_id.to_string()))
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let account = identity
            .create_delegated_account(
                crate::server::DELEGATED_ISSUER,
                "subject-1",
                "Ada",
                Role::Owner,
            )
            .await
            .unwrap();
        store
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "offline-directory".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(account.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(identity);
        drop(store);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        let offline = backend.read_directory(space_id).await.unwrap();
        assert_eq!(offline.roles, vec![(account.id, Role::Owner)]);
        assert_eq!(offline.accounts.get("subject-1"), Some(&account.id));
    }

    #[tokio::test]
    async fn restore_removes_legacy_worker_tokens_through_the_backend() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = Store::open_with_space(&home, Some(&space_id.to_string()))
            .await
            .unwrap();
        drop(store);
        let workers = home.root().join("state").join("workers");
        std::fs::create_dir_all(&workers).unwrap();
        std::fs::write(workers.join("computer.token"), b"old token").unwrap();

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        backend.prepare_restore(space_id).await.unwrap();
        assert!(!workers.join("computer.token").exists());
    }

    #[tokio::test]
    async fn a_missing_space_directory_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        assert!(matches!(
            backend.read_directory(Id::new()).await,
            Err(SpaceBackendError::DirectoryUnavailable)
        ));
    }

    #[tokio::test]
    async fn a_missing_space_directory_is_not_available() {
        let directory = tempfile::tempdir().unwrap();
        let backend = SqliteSpaceBackend::new(directory.path().join("spaces"));

        assert!(!backend.directory_available(Id::new()).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_space_directory_is_not_available() {
        let directory = tempfile::tempdir().unwrap();
        let spaces = directory.path().join("spaces");
        let outside = directory.path().join("outside");
        std::fs::create_dir_all(&spaces).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let space_id = Id::new();
        std::os::unix::fs::symlink(&outside, spaces.join(space_id.to_string())).unwrap();
        let backend = SqliteSpaceBackend::new(spaces);

        assert!(!backend.directory_available(space_id).await.unwrap());
    }
}
