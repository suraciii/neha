//! Offline deployment maintenance that uses the Space's normal database path
//! and schema migration.

use std::path::Path;

use crate::{Home, Store, StoreError};

/// Opens a restored Space, migrates its database, and clears every credential
/// that could authenticate a Client or Worker from before the restore.
///
/// The caller must own the Home and keep the deployment stopped. This does not
/// prepare the Home: it preserves backed-up files and only renames a legacy
/// database before letting [`Store::open`] run the authoritative schema
/// migration.
pub async fn invalidate_restored_credentials(root: &Path) -> Result<(), StoreError> {
    let home = Home::resolve(root)?;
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

    let store = Store::open(&home).await?;
    let invalidated = store.invalidate_restored_credentials().await;
    let closed = store.close().await;
    invalidated?;
    closed?;
    Ok(())
}
