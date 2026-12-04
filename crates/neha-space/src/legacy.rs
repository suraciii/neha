//! One-time import of auxiliary state written before schema version 33.
//!
//! The database wins every primary-key conflict. The import marker commits in
//! the same transaction as the rows. Files leave only after that commit; when
//! the marker exists, residual files are removed without being imported again.

use std::fs;
use std::path::{Path, PathBuf};

use neha::id::Id;
use neha::time::Timestamp;
use serde::Deserialize;

use crate::deployment::ensure_real_directory;
use crate::home::Home;
use crate::secrets::Secrets;
use crate::store::{Store, StoreError, StoredPushSubscription, StoredSecret};

#[cfg(feature = "test-support")]
static FAIL_CLEANUP: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Makes legacy file cleanup fail after the database import commits.
#[cfg(feature = "test-support")]
pub fn fail_cleanup_for_test(root: &Path) {
    FAIL_CLEANUP.lock().unwrap().insert(root.to_path_buf());
}

/// Restores legacy file cleanup after a test failure injection.
#[cfg(feature = "test-support")]
pub fn reset_cleanup_failure_for_test(root: &Path) {
    FAIL_CLEANUP.lock().unwrap().remove(root);
}

#[cfg(feature = "test-support")]
fn cleanup_fails_for_test(root: &Path) -> bool {
    FAIL_CLEANUP.lock().unwrap().contains(root)
}

#[derive(Default, Deserialize)]
struct LegacyPushStore {
    #[serde(default)]
    subscriptions: Vec<LegacySubscription>,
}

#[derive(Deserialize)]
struct LegacySubscription {
    endpoint: String,
    p256dh: String,
    auth: String,
    account: Id,
    #[serde(default)]
    session: Option<Id>,
}

/// Imports recognized legacy files once, then removes them. A committed marker
/// turns later runs into cleanup-only passes. `secrets/master.key` is never
/// part of the import.
pub(crate) async fn import(
    home: &Home,
    store: &Store,
    secrets: &Secrets,
) -> Result<(), StoreError> {
    validate_legacy_paths(home)?;
    if store.legacy_import_done().await? {
        return cleanup_files(home, collect_legacy_files(home)?);
    }

    let now = Timestamp::now().as_microseconds();
    let mut stored_secrets = Vec::new();
    let mut subscriptions = Vec::new();
    let mut files = Vec::new();

    let push_path = home.root().join("state").join("push.json");
    if let Some(bytes) = read_regular(&push_path)? {
        let legacy: LegacyPushStore = serde_json::from_slice(&bytes).map_err(|_| {
            StoreError::Corrupt("legacy push subscriptions are unreadable".to_owned())
        })?;
        subscriptions.extend(
            legacy
                .subscriptions
                .into_iter()
                .map(|row| StoredPushSubscription {
                    endpoint: row.endpoint,
                    account_id: row.account.to_string(),
                    session_id: row.session.map(|session| session.to_string()),
                    p256dh: row.p256dh,
                    auth: row.auth,
                    created_at: now,
                }),
        );
        files.push(push_path);
    }

    let secrets_root = home.root().join("secrets");
    let vapid_path = secrets_root.join("vapid.key");
    if let Some(sealed) = read_regular(&vapid_path)? {
        let plain = secrets
            .open_legacy(&sealed)
            .map_err(|_| StoreError::Corrupt("the legacy VAPID key cannot be opened".to_owned()))?;
        stored_secrets.push(sealed_row(secrets, "vapid", &plain, now)?);
        files.push(vapid_path);
    }

    for entry in entries(&secrets_root)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry.file_type().map_err(io_error)?;
        if file_type.is_symlink() {
            if name.starts_with("provider-") || name.starts_with("mcp-") {
                return Err(StoreError::Corrupt(
                    "a legacy secret path is not a regular file".to_owned(),
                ));
            }
            continue;
        }
        if file_type.is_file() {
            let Some(provider) = name
                .strip_prefix("provider-")
                .and_then(|name| name.strip_suffix(".key"))
                .and_then(|name| name.parse::<Id>().ok())
            else {
                continue;
            };
            let sealed = read_entry(&entry)?;
            let plain = secrets.open_legacy(&sealed).map_err(|_| {
                StoreError::Corrupt("a legacy Provider key cannot be opened".to_owned())
            })?;
            let name = format!("provider:{provider}");
            stored_secrets.push(sealed_row(secrets, &name, &plain, now)?);
            files.push(entry.path());
        } else if name
            .strip_prefix("provider-")
            .and_then(|name| name.strip_suffix(".key"))
            .and_then(|name| name.parse::<Id>().ok())
            .is_some()
        {
            return Err(StoreError::Corrupt(
                "a legacy Provider key is not a regular file".to_owned(),
            ));
        } else if file_type.is_dir() {
            let Some(server) = name
                .strip_prefix("mcp-")
                .and_then(|name| name.parse::<Id>().ok())
            else {
                continue;
            };
            for credential in entries(&entry.path())? {
                let credential_type = credential.file_type().map_err(io_error)?;
                let file = credential.file_name().to_string_lossy().into_owned();
                if !credential_type.is_file() {
                    if recognized_mcp_file(&file) {
                        return Err(StoreError::Corrupt(
                            "a legacy MCP credential is not a regular file".to_owned(),
                        ));
                    }
                    continue;
                }
                let scope = if file == "space.key" {
                    None
                } else if let Some(user) = file
                    .strip_prefix("user-")
                    .and_then(|name| name.strip_suffix(".key"))
                    .and_then(|name| name.parse::<Id>().ok())
                {
                    Some(user)
                } else {
                    continue;
                };
                let sealed = read_entry(&credential)?;
                let plain = secrets.open_legacy(&sealed).map_err(|_| {
                    StoreError::Corrupt("a legacy MCP credential cannot be opened".to_owned())
                })?;
                let suffix = scope.map_or_else(|| "space".to_owned(), |user| user.to_string());
                let name = format!("mcp:{server}:{suffix}");
                stored_secrets.push(sealed_row(secrets, &name, &plain, now)?);
                files.push(credential.path());
            }
        }
    }

    let workers = home.root().join("state").join("workers");
    for entry in entries(&workers)? {
        let entry_type = entry.file_type().map_err(io_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry_type.is_file() {
            if name
                .strip_suffix(".token")
                .and_then(|name| name.parse::<Id>().ok())
                .is_some()
            {
                return Err(StoreError::Corrupt(
                    "a legacy Worker token is not a regular file".to_owned(),
                ));
            }
            continue;
        }
        let Some(computer) = name
            .strip_suffix(".token")
            .and_then(|name| name.parse::<Id>().ok())
        else {
            continue;
        };
        let token = fs::read_to_string(entry.path()).map_err(io_error)?;
        let token = token.trim();
        if token.is_empty() {
            files.push(entry.path());
            continue;
        }
        let name = format!("worker:{computer}");
        stored_secrets.push(sealed_row(secrets, &name, token.as_bytes(), now)?);
        files.push(entry.path());
    }

    // This transaction also writes meta.legacy_import_done, including when no
    // legacy rows existed. A later old file is therefore residue, not authority.
    store
        .import_legacy_state(stored_secrets, subscriptions)
        .await?;
    cleanup_files(home, files)
}

fn validate_legacy_paths(home: &Home) -> Result<(), StoreError> {
    let state = home.root().join("state");
    ensure_real_directory(&state)?;
    ensure_real_directory(&state.join("workers"))?;
    let secrets = home.root().join("secrets");
    ensure_real_directory(&secrets)?;
    for entry in entries(&secrets)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("mcp-") {
            ensure_real_directory(&entry.path())?;
        }
    }
    Ok(())
}

fn collect_legacy_files(home: &Home) -> Result<Vec<PathBuf>, StoreError> {
    let mut files = Vec::new();
    let push = home.root().join("state").join("push.json");
    if regular_file(&push)? {
        files.push(push);
    }
    let secrets = home.root().join("secrets");
    let vapid = secrets.join("vapid.key");
    if regular_file(&vapid)? {
        files.push(vapid);
    }
    for entry in entries(&secrets)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry.file_type().map_err(io_error)?;
        if file_type.is_file()
            && name
                .strip_prefix("provider-")
                .and_then(|name| name.strip_suffix(".key"))
                .and_then(|name| name.parse::<Id>().ok())
                .is_some()
        {
            files.push(entry.path());
        } else if name
            .strip_prefix("provider-")
            .and_then(|name| name.strip_suffix(".key"))
            .and_then(|name| name.parse::<Id>().ok())
            .is_some()
        {
            return Err(StoreError::Corrupt(
                "a legacy Provider key is not a regular file".to_owned(),
            ));
        } else if file_type.is_dir()
            && name
                .strip_prefix("mcp-")
                .and_then(|name| name.parse::<Id>().ok())
                .is_some()
        {
            for credential in entries(&entry.path())? {
                let credential_type = credential.file_type().map_err(io_error)?;
                let file = credential.file_name().to_string_lossy().into_owned();
                if credential_type.is_file() && recognized_mcp_file(&file) {
                    files.push(credential.path());
                } else if recognized_mcp_file(&file) {
                    return Err(StoreError::Corrupt(
                        "a legacy MCP credential is not a regular file".to_owned(),
                    ));
                }
            }
        }
    }
    let workers = home.root().join("state").join("workers");
    for entry in entries(&workers)? {
        let entry_type = entry.file_type().map_err(io_error)?;
        let recognized = entry
            .file_name()
            .to_string_lossy()
            .strip_suffix(".token")
            .and_then(|name| name.parse::<Id>().ok())
            .is_some();
        if entry_type.is_file() && recognized {
            files.push(entry.path());
        } else if recognized {
            return Err(StoreError::Corrupt(
                "a legacy Worker token is not a regular file".to_owned(),
            ));
        }
    }
    Ok(files)
}

fn recognized_mcp_file(name: &str) -> bool {
    name == "space.key"
        || name
            .strip_prefix("user-")
            .and_then(|name| name.strip_suffix(".key"))
            .and_then(|name| name.parse::<Id>().ok())
            .is_some()
}

#[cfg_attr(not(feature = "test-support"), allow(unused_variables))]
fn cleanup_files(home: &Home, files: Vec<PathBuf>) -> Result<(), StoreError> {
    for file in files {
        #[cfg(feature = "test-support")]
        if cleanup_fails_for_test(home.root()) {
            return Err(StoreError::Corrupt(
                "legacy cleanup failed for a test".to_owned(),
            ));
        }
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(())
}

fn sealed_row(
    secrets: &Secrets,
    name: &str,
    plain: &[u8],
    now: i64,
) -> Result<StoredSecret, StoreError> {
    Ok(StoredSecret {
        name: name.to_owned(),
        ciphertext: secrets
            .seal_named(name, plain)
            .map_err(|_| StoreError::Corrupt("a legacy credential cannot be sealed".to_owned()))?,
        updated_at: now,
    })
}

fn entries(path: &Path) -> Result<Vec<fs::DirEntry>, StoreError> {
    match fs::read_dir(path) {
        Ok(entries) => entries.map(|entry| entry.map_err(io_error)).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error(error)),
    }
}

fn regular_file(path: &Path) -> Result<bool, StoreError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(error)),
    };
    if metadata.is_file() && !metadata.file_type().is_symlink() {
        Ok(true)
    } else {
        Err(StoreError::Corrupt(
            "a legacy state path is not a regular file".to_owned(),
        ))
    }
}

fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    if !regular_file(path)? {
        return Ok(None);
    }
    fs::read(path).map(Some).map_err(io_error)
}

fn read_entry(entry: &fs::DirEntry) -> Result<Vec<u8>, StoreError> {
    fs::read(entry.path()).map_err(io_error)
}

fn io_error(error: std::io::Error) -> StoreError {
    StoreError::Database(sqlx::Error::Io(error))
}

/// Returns whether a legacy sealed Provider, MCP, or VAPID value is present.
pub(crate) fn has_sealed_files(home: &Home) -> Result<bool, StoreError> {
    validate_legacy_paths(home)?;
    if home.root().join("secrets/vapid.key").exists() {
        return Ok(true);
    }
    for entry in entries(&home.root().join("secrets"))? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("provider-") || name.starts_with("mcp-") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Removes legacy Worker tokens after a failed restore import.
///
/// A restored credential must never wait on disk for a later successful
/// import. This exceptional cleanup is limited to Worker tokens; ordinary
/// startup leaves every failed import in place for retry.
pub(crate) fn discard_legacy_worker_tokens(home: &Home) -> Result<(), StoreError> {
    let state = home.root().join("state");
    ensure_real_directory(&state)?;
    let workers = state.join("workers");
    ensure_real_directory(&workers)?;
    for entry in entries(&workers)? {
        if entry.file_type().map_err(io_error)?.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .strip_suffix(".token")
                .and_then(|name| name.parse::<Id>().ok())
                .is_some()
        {
            fs::remove_file(entry.path()).map_err(io_error)?;
        }
    }
    Ok(())
}
