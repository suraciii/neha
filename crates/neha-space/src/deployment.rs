//! Offline deployment maintenance that uses the Space's normal database path
//! and schema migration.

use std::path::Path;
use std::sync::Arc;

use crate::config::DeploymentMode;
use crate::{Home, Secrets, Store, StoreError};

/// Opens a restored Space, migrates its database, and clears every credential
/// that could authenticate a Client or Worker from before the restore.
///
/// The caller must own the Home and keep the deployment stopped. This does not
/// prepare the Home: it preserves backed-up files and only renames a legacy
/// database before letting [`Store::open`] run the authoritative schema
/// migration.
pub async fn invalidate_restored_credentials(
    root: &Path,
    space_id: Option<&str>,
) -> Result<(), StoreError> {
    invalidate_restored_credentials_inner(root, space_id, false).await
}

/// Restores a Space that Hosting requires to have a database.
///
/// The layout and the current or legacy database file are validated before the
/// one legacy rename runs, so a symlinked `db` directory cannot redirect it.
pub(crate) async fn prepare_restored_credentials(
    root: &Path,
    space_id: Option<&str>,
) -> Result<(), StoreError> {
    invalidate_restored_credentials_inner(root, space_id, true).await
}

async fn invalidate_restored_credentials_inner(
    root: &Path,
    space_id: Option<&str>,
    require_database: bool,
) -> Result<(), StoreError> {
    let home = Home::resolve(root).map_err(|error| StoreError::Home(error.to_string()))?;
    home.validate_layout()
        .map_err(|error| StoreError::Home(error.to_string()))?;
    ensure_real_directory(&home.root().join("db"))?;
    ensure_real_directory(&home.root().join("state"))?;
    if require_database {
        ensure_database_present(&home)?;
    }
    crate::home::rename_legacy_database(home.root())
        .map_err(|error| StoreError::Home(error.to_string()))?;
    match std::fs::symlink_metadata(home.db_path()) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(StoreError::Corrupt(
                "the restored Space database is not a regular file".to_owned(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(StoreError::Database(error.to_string())),
    }

    let store = Arc::new(Store::open_with_space(&home, space_id).await?);
    let deployment =
        DeploymentMode::from_env().map_err(|error| StoreError::Corrupt(error.to_string()))?;
    let kek = if deployment == DeploymentMode::Local {
        None
    } else {
        match crate::kek::from_env() {
            Ok(Some(provider)) => {
                provider
                    .load()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                Some(provider)
            }
            Ok(None) => None,
            Err(error) => return Err(StoreError::Corrupt(error.to_string())),
        }
    };
    let key_available = kek.is_some() || home.root().join("secrets/master.key").is_file();
    let key_missing = !key_available
        && (store.has_encrypted_rows().await? || crate::legacy::has_sealed_files(&home)?);
    if !key_available && !key_missing {
        // A pre-secret Home has no master key to preserve. Create one so its
        // plaintext Worker tokens and push state can follow the normal
        // import path; a Home with ciphertext takes the failure path below.
        std::fs::create_dir_all(home.root().join("secrets"))
            .map_err(|error| StoreError::Database(error.to_string()))?;
    }
    let secrets = if key_missing {
        Err(StoreError::Corrupt(
            "the restored Space has sealed secrets but no master key".to_owned(),
        ))
    } else {
        Secrets::load_with_kek(
            &home,
            store.clone(),
            store.space_scope().to_owned(),
            deployment,
            kek,
        )
        .await
        .map_err(|error| StoreError::Corrupt(error.to_string()))
    };
    let imported = match &secrets {
        Ok(secrets) => crate::legacy::import(&home, store.as_ref(), secrets).await,
        Err(error) => Err(StoreError::Corrupt(error.to_string())),
    };
    let discarded = if imported.is_err() {
        // A failed import must not leave a restored Worker token waiting on
        // disk for a later normal start to import and revive.
        crate::legacy::discard_legacy_worker_tokens(&home)
    } else {
        Ok(())
    };
    let invalidated = store.invalidate_restored_credentials().await;
    drop(secrets);
    let store = Arc::try_unwrap(store).map_err(|_| StoreError::WriterGone)?;
    let closed = store.close().await;
    imported?;
    discarded?;
    invalidated?;
    closed?;
    Ok(())
}

/// Requires a regular current or legacy database before any legacy rename.
fn ensure_database_present(home: &Home) -> Result<(), StoreError> {
    let legacy = home
        .root()
        .join("db")
        .join(crate::home::LEGACY_DATABASE_FILE);
    for path in [home.db_path(), legacy] {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
                return Ok(());
            }
            Ok(_) => {
                return Err(StoreError::Corrupt(
                    "the restored Space database is not a regular file".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(StoreError::Database(error.to_string())),
        }
    }
    Err(StoreError::Corrupt(
        "the restored Space has no database".to_owned(),
    ))
}

pub(crate) fn ensure_real_directory(path: &Path) -> Result<(), StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(StoreError::Corrupt(
            "a restored Space directory is not a real directory".to_owned(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(StoreError::Database(error.to_string())),
    }
}
