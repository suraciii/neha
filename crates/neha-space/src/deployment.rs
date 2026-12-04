//! Offline deployment maintenance that uses the Space's normal database path
//! and schema migration.

use std::path::Path;
use std::sync::Arc;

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
    let home = Home::resolve(root)?;
    home.validate_layout()?;
    ensure_real_directory(&home.root().join("db"))?;
    ensure_real_directory(&home.root().join("state"))?;
    crate::home::rename_legacy_database(home.root())?;
    match std::fs::symlink_metadata(home.db_path()) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(StoreError::Corrupt(
                "the restored Space database is not a regular file".to_owned(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(StoreError::Database(sqlx::Error::Io(error))),
    }

    let store = Arc::new(Store::open_with_space(&home, space_id).await?);
    let key_available = std::env::var_os("NEHA_MASTER_KEY").is_some()
        || home.root().join("secrets/master.key").is_file();
    let key_missing = !key_available
        && (store.has_encrypted_rows().await? || crate::legacy::has_sealed_files(&home)?);
    if !key_available && !key_missing {
        // A pre-secret Home has no master key to preserve. Create one so its
        // plaintext Worker tokens and push state can follow the normal
        // import path; a Home with ciphertext takes the failure path below.
        std::fs::create_dir_all(home.root().join("secrets"))
            .map_err(|error| StoreError::Database(sqlx::Error::Io(error)))?;
    }
    let secrets = if key_missing {
        Err(StoreError::Corrupt(
            "the restored Space has sealed secrets but no master key".to_owned(),
        ))
    } else {
        Secrets::load(&home, Arc::clone(&store), store.space_scope().to_owned())
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))
    };
    let imported = match &secrets {
        Ok(secrets) => crate::legacy::import(&home, &store, secrets).await,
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

pub(crate) fn ensure_real_directory(path: &Path) -> Result<(), StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(StoreError::Corrupt(
            "a restored Space directory is not a real directory".to_owned(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(StoreError::Database(sqlx::Error::Io(error))),
    }
}
