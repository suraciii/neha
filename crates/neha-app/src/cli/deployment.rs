//! Offline deployment backup and restore.
//!
//! The Operator stops the service before running either command. A backup is
//! built in a sibling `.partial` directory and published with one rename. A
//! restore validates the complete snapshot, extracts and invalidates restored
//! credentials in a private staging directory, and only then replaces the
//! target. Neither command prints file contents.
//!
//! The data and snapshot trees must stay offline and unchanged for the whole
//! command. Regular files are opened without following symlinks and their
//! device/inode identity is checked; directory identities are checked before
//! and after each traversal. Standard-library directory reads are still
//! path-based, so a privileged local process that concurrently replaces a
//! directory is outside this command's trust model.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::escape_text;

const MANIFEST: &str = "MANIFEST.json";
const FORMAT: &str = "neha-deployment-backup/1";
/// The deployment's relay TLS-ask identity, kept per computer.
const RELAY_KEY_PATH: &str = "host/relay.key";
/// The desktop's saved relay invite token, kept per computer.
const RELAY_TOKEN_PATH: &str = "host/relay-token";
/// The self-hosted direct-access Space identity, kept per computer.
const P2P_KEY_PATH: &str = "host/p2p.key";
/// The stable UDP port direct clients remember, kept per computer.
const P2P_PORT_PATH: &str = "host/p2p.port";
/// The non-secret direct-access profile derived from the key and live endpoint.
const P2P_PROFILE_PATH: &str = "host/p2p.json";
#[derive(Subcommand)]
pub(super) enum DeploymentCommand {
    /// Copy a stopped deployment into a verified snapshot.
    Backup {
        /// The Hosting root that contains the Host database.
        #[arg(long)]
        data: PathBuf,
        /// The snapshot directory to create.
        #[arg(long)]
        to: PathBuf,
        /// Skip runtime *.pid and *.sock files even though the service may be running.
        #[arg(long)]
        allow_running: bool,
    },
    /// Verify a snapshot without changing its target.
    Verify {
        /// The snapshot directory containing MANIFEST.json.
        #[arg(long)]
        from: PathBuf,
    },
    /// Restore a snapshot, invalidate credentials, and require Local Computers to pair again.
    Restore {
        /// The snapshot directory containing MANIFEST.json.
        #[arg(long)]
        from: PathBuf,
        /// The Hosting root to restore into.
        #[arg(long)]
        data: PathBuf,
        /// Keep a non-empty target as <data>.before-restore-<UTC timestamp>.
        #[arg(long)]
        force: bool,
    },
    /// Reset a locked-out Account's password while the deployment is stopped.
    ///
    /// Reads the new password from the terminal without echo, or from standard
    /// input with --password-stdin. The password is never accepted on the
    /// command line.
    ResetPassword {
        /// The Account's username or email address.
        #[arg(long)]
        account: String,
        /// The Hosting root that contains host/host.db; defaults to NEHA_HOME.
        #[arg(long, env = "NEHA_HOME")]
        data: Option<PathBuf>,
        /// Read the new password from standard input instead of a terminal prompt.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Remove a locked-out Account's Authenticator while the deployment is stopped.
    ResetAuthenticator {
        /// The Account's username or email address.
        #[arg(long)]
        account: String,
        /// The Hosting root that contains host/host.db; defaults to NEHA_HOME.
        #[arg(long, env = "NEHA_HOME")]
        data: Option<PathBuf>,
    },
    /// Check deployment health, setup phase, and ordered next actions.
    Doctor {
        /// The Hosting root that contains host/; defaults to NEHA_HOME.
        #[arg(long, env = "NEHA_HOME")]
        data: Option<PathBuf>,
        /// Local Space URL to probe; defaults to http://127.0.0.1:<NEHA_PORT|7337>.
        #[arg(long)]
        local_url: Option<String>,
        /// Optional public HTTPS URL routed through a reverse proxy or load balancer.
        #[arg(long)]
        public_url: Option<String>,
        /// Print structured JSON instead of a plain-text summary.
        #[arg(long)]
        json: bool,
    },
    /// Print the active one-time Setup URL for an uninitialized deployment.
    SetupUrl {
        /// The Hosting root that contains host/; defaults to NEHA_HOME.
        #[arg(long, env = "NEHA_HOME")]
        data: Option<PathBuf>,
        /// Override the public origin used to format the Setup URL.
        #[arg(long)]
        origin: Option<String>,
        /// Invalidate any existing unused setup token and issue a fresh one.
        #[arg(long)]
        rotate: bool,
        /// Print structured JSON instead of a single URL line.
        #[arg(long)]
        json: bool,
    },
    /// Inspect and verify Space database integrity offline.
    Db {
        #[command(subcommand)]
        command: super::db::DbCommand,
    },
    /// Download or refresh the client installers a Deployment serves.
    Downloads {
        #[command(subcommand)]
        command: super::downloads::DownloadsCommand,
    },
    /// Migrate a stopped SQLite Home or deployment to PostgreSQL.
    MigrateDb(#[command(flatten)] super::migrate_db::MigrateDb),
    /// Expand or contract the PostgreSQL schema for a Cluster rollout.
    MigrateSchema(#[command(flatten)] super::migrate_schema::MigrateSchema),
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: String,
    created_at: String,
    source: String,
    files: Vec<ManifestFile>,
    #[serde(default)]
    neha_version: Option<String>,
    #[serde(default)]
    host_schema_version: Option<i64>,
    #[serde(default)]
    space_schema_version: Option<i64>,
    #[serde(default)]
    space_count: Option<u64>,
    #[serde(default)]
    skipped: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    path: String,
    size: u64,
    sha256: String,
    #[serde(default)]
    mode: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TargetState {
    Absent,
    Empty,
    NonEmpty,
}

struct SnapshotScan {
    files: BTreeMap<String, fs::Metadata>,
    directories: Vec<(String, Permissions)>,
}

struct VerifiedSnapshot {
    manifest: Manifest,
    scan: SnapshotScan,
}

/// A directory removed when an operation fails before it is published.
struct CleanupDirectory {
    path: PathBuf,
    armed: bool,
}

impl CleanupDirectory {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn published(&mut self) {
        self.armed = false;
    }
}

impl Drop for CleanupDirectory {
    fn drop(&mut self) {
        if self.armed {
            remove_directory_tree(&self.path);
        }
    }
}

pub(super) async fn run(command: DeploymentCommand) -> Result<()> {
    match command {
        DeploymentCommand::Backup {
            data,
            to,
            allow_running,
        } => backup(&data, &to, allow_running),
        DeploymentCommand::Verify { from } => verify(&from),
        DeploymentCommand::Restore { from, data, force } => restore(&from, &data, force).await,
        DeploymentCommand::ResetPassword {
            account,
            data,
            password_stdin,
        } => reset_password(&account, data.as_deref(), password_stdin).await,
        DeploymentCommand::ResetAuthenticator { account, data } => {
            reset_authenticator(&account, data.as_deref()).await
        }
        DeploymentCommand::Doctor {
            data,
            local_url,
            public_url,
            json,
        } => {
            super::deployment_doctor::doctor(
                data.as_deref(),
                local_url.as_deref(),
                public_url.as_deref(),
                json,
            )
            .await
        }
        DeploymentCommand::SetupUrl {
            data,
            origin,
            rotate,
            json,
        } => {
            super::deployment_doctor::setup_url(data.as_deref(), origin.as_deref(), rotate, json)
                .await
        }
        DeploymentCommand::Db { command } => super::db::run(command).await,
        DeploymentCommand::Downloads { command } => super::downloads::run(command).await,
        DeploymentCommand::MigrateDb(command) => super::migrate_db::run(command).await,
        DeploymentCommand::MigrateSchema(command) => super::migrate_schema::run(command).await,
    }
}

/// Resets a locked-out Account's password on a stopped SQLite deployment or a
/// PostgreSQL deployment named by `NEHA_DATABASE_URL`.
async fn reset_password(account: &str, data: Option<&Path>, password_stdin: bool) -> Result<()> {
    let password = read_new_password(password_stdin)?;
    let database_url = postgres_url()?;
    #[cfg(feature = "postgres")]
    if let Some(url) = database_url.as_deref() {
        return reset_password_in_postgres(url, account, &password).await;
    }
    #[cfg(not(feature = "postgres"))]
    let _ = database_url;
    let root = offline_root(data)?;
    ensure_stopped(&root)?;
    let recovered = neha_host::recover_password(&root, account, &password)
        .await
        .context("the password could not be reset")?;
    print_password_recovery(&recovered, false);
    Ok(())
}

/// Removes a locked-out Account's Authenticator on a stopped deployment.
async fn reset_authenticator(account: &str, data: Option<&Path>) -> Result<()> {
    let database_url = postgres_url()?;
    #[cfg(feature = "postgres")]
    if let Some(url) = database_url.as_deref() {
        return reset_authenticator_in_postgres(url, account).await;
    }
    #[cfg(not(feature = "postgres"))]
    let _ = database_url;
    let root = offline_root(data)?;
    ensure_stopped(&root)?;
    let recovered = neha_host::recover_authenticator(&root, account)
        .await
        .context("the Authenticator could not be removed")?;
    print_authenticator_recovery(&recovered, false);
    Ok(())
}

#[cfg(feature = "postgres")]
async fn reset_password_in_postgres(url: &str, account: &str, password: &str) -> Result<()> {
    let recovered = neha_host::recover_password_postgres(url, account, password)
        .await
        .context("the password could not be reset")?;
    print_password_recovery(&recovered, true);
    Ok(())
}

#[cfg(feature = "postgres")]
async fn reset_authenticator_in_postgres(url: &str, account: &str) -> Result<()> {
    let recovered = neha_host::recover_authenticator_postgres(url, account)
        .await
        .context("the Authenticator could not be removed")?;
    print_authenticator_recovery(&recovered, true);
    Ok(())
}

/// Returns the PostgreSQL URL when this command targets a Cluster deployment.
pub(super) fn postgres_url() -> Result<Option<String>> {
    let Ok(value) = std::env::var("NEHA_DATABASE_URL") else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() || value == "sqlite://" || value.starts_with("sqlite:") {
        return Ok(None);
    }
    if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
        bail!("NEHA_DATABASE_URL must be a postgres:// or postgresql:// URL");
    }
    #[cfg(not(feature = "postgres"))]
    bail!("this build does not support PostgreSQL; use a server build for a Cluster deployment");
    #[cfg(feature = "postgres")]
    Ok(Some(value.to_owned()))
}

/// Returns the SQLite Hosting root this recovery command operates on.
pub(super) fn offline_root(data: Option<&Path>) -> Result<PathBuf> {
    match data {
        Some(data) => Ok(absolute_normalized(data)?),
        None => bail!("pass --data <path> or set NEHA_HOME to the deployment's data directory"),
    }
}

/// Reads the new password without echoing it.
///
/// A terminal asks twice; standard input is read once with
/// `--password-stdin`. Neither path accepts the password as an argument, where
/// it would be visible in the process list and shell history.
fn read_new_password(password_stdin: bool) -> Result<String> {
    let password = if password_stdin {
        read_password_stdin()?
    } else if std::io::stdin().is_terminal() {
        let first =
            rpassword::prompt_password("New password: ").context("cannot read the new password")?;
        let second = rpassword::prompt_password("Repeat the new password: ")
            .context("cannot read the new password")?;
        ensure!(first == second, "the passwords do not match");
        first
    } else {
        bail!(
            "standard input is not a terminal; pass --password-stdin with the new password on stdin"
        );
    };
    ensure!(
        password.len() >= neha_host::MIN_PASSWORD_BYTES,
        "a password is at least 8 characters"
    );
    Ok(password)
}

fn read_password_stdin() -> Result<String> {
    let mut password = String::new();
    std::io::stdin()
        .read_to_string(&mut password)
        .context("cannot read the new password from standard input")?;
    let password = password
        .strip_suffix("\r\n")
        .or_else(|| password.strip_suffix('\n'))
        .unwrap_or(&password)
        .to_owned();
    ensure!(
        !password.is_empty(),
        "standard input carried no new password"
    );
    Ok(password)
}

fn print_password_recovery(recovered: &neha_host::RecoveredAccount, postgres: bool) {
    print_recovery_account("Reset the password for", recovered);
    println!("Every existing Session, Space credential, and sign-in handoff was revoked.");
    if postgres {
        println!(
            "Restart the service, or wait for its active WebSocket sessions to close, before signing in."
        );
    } else {
        println!("Start the deployment again and sign in with the new password.");
    }
}

fn print_authenticator_recovery(recovered: &neha_host::RecoveredAccount, postgres: bool) {
    print_recovery_account("Removed the Authenticator for", recovered);
    if !recovered.recovery.removed_authenticator {
        println!("That Account had no Authenticator to remove.");
    }
    println!("Every existing Session, Space credential, and sign-in handoff was revoked.");
    if postgres {
        println!(
            "Restart the service, or wait for its active WebSocket sessions to close, before signing in."
        );
    } else {
        println!("Start the deployment again and sign in with the password alone.");
    }
}

fn print_recovery_account(prefix: &str, recovered: &neha_host::RecoveredAccount) {
    let account = &recovered.account;
    let name = account
        .email
        .as_deref()
        .or(account.username.as_deref())
        .unwrap_or(&account.display_name);
    println!("{prefix} {}.", escape_text(name));
    println!(
        "Revoked {} Host Session(s), {} Space credential(s), and {} pending handoff(s).",
        recovered.recovery.revoked.sessions.len(),
        recovered.recovery.revoked.credentials.len(),
        recovered.recovery.revoked_handoffs
    );
}

fn backup(data: &Path, to: &Path, allow_running: bool) -> Result<()> {
    let source = absolute_normalized(data)?;
    reject_symlink_components(&source)?;
    let source_metadata = fs::symlink_metadata(&source)
        .with_context(|| format!("cannot inspect data directory {}", shown(&source)))?;
    ensure!(source_metadata.is_dir(), "data is not a directory");
    ensure!(
        fs::symlink_metadata(host_database_path(&source))
            .map(|metadata| metadata.is_file())
            .unwrap_or(false),
        "data directory has no regular {}",
        host_database_relative()
    );

    if !allow_running {
        ensure_stopped(&source).context(
            "stop the deployment before backup, or pass --allow-running to skip runtime files",
        )?;
    }

    let target = absolute_normalized(to)?;
    reject_symlink_components(&target)?;
    ensure!(
        !paths_overlap(&source, &target),
        "data and snapshot directories must not contain each other"
    );
    ensure!(
        matches!(
            target_state(&target, false)?,
            TargetState::Absent | TargetState::Empty
        ),
        "snapshot target already exists and is not empty"
    );

    let partial = sibling_with_suffix(&target, ".partial")?;
    reject_symlink_components(&partial)?;
    match fs::symlink_metadata(&partial) {
        Ok(_) => bail!("snapshot partial directory already exists"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot inspect snapshot partial directory"),
    }

    create_private_directory(&partial)?;
    let mut cleanup = CleanupDirectory::new(partial.clone());
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut directories = vec![(partial.clone(), private_permissions())];
    copy_tree(
        &source,
        &partial,
        Path::new(""),
        &mut files,
        &mut skipped,
        &mut directories,
        allow_running,
    )?;
    files.sort_by(|left, right| left.path.cmp(&right.path));
    skipped.sort();

    let source_text = source
        .to_str()
        .context("the data directory path is not valid UTF-8")?;
    let manifest = Manifest {
        format: FORMAT.to_owned(),
        created_at: utc_timestamp("%Y-%m-%dT%H:%M:%S%.fZ")?,
        source: source_text.to_owned(),
        files,
        neha_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        host_schema_version: Some(neha_host::HOST_SCHEMA_VERSION),
        space_schema_version: Some(neha_space::SCHEMA_VERSION),
        space_count: Some(count_spaces(&source)?),
        skipped,
    };
    write_manifest(&partial.join(MANIFEST), &manifest)?;
    for (directory, permissions) in directories.into_iter().rev() {
        fs::set_permissions(directory, permissions)
            .context("cannot preserve a snapshot directory's permissions")?;
    }

    rename_over_empty(&partial, &target)?;
    cleanup.published();
    println!("Deployment backup written to {}.", shown(&target));
    Ok(())
}

async fn restore(from: &Path, data: &Path, force: bool) -> Result<()> {
    let snapshot = absolute_normalized(from)?;
    reject_symlink_components(&snapshot)?;
    ensure!(
        fs::symlink_metadata(&snapshot)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false),
        "snapshot is not a directory"
    );

    let target = absolute_normalized(data)?;
    reject_symlink_components(&target)?;
    ensure!(
        !paths_overlap(&snapshot, &target),
        "snapshot and restore directories must not contain each other"
    );
    let state = target_state(&target, true)?;
    ensure!(
        state != TargetState::NonEmpty || force,
        "restore target is not empty; use --force to keep it beside the restored data"
    );

    let VerifiedSnapshot { manifest, scan } = validate_snapshot(&snapshot)?;

    let parent = target
        .parent()
        .context("restore target has no parent directory")?;
    let staging = tempfile::Builder::new()
        .prefix(".neha-restore-")
        .permissions(private_permissions())
        .tempdir_in(parent)
        .context("cannot create a private restore staging directory")?;
    let file_permissions = extract_snapshot(&snapshot, &scan, &manifest, staging.path())?;
    invalidate_restored_credentials(staging.path()).await?;
    for (path, permissions) in file_permissions {
        match fs::set_permissions(&path, permissions) {
            Ok(()) => {}
            // A snapshot entry that is already absent stays skipped.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "cannot preserve restored file permissions at {}",
                        shown(&path)
                    )
                });
            }
        }
    }
    preserve_existing_device_files(&target, staging.path())?;
    for (relative, permissions) in scan.directories.iter().rev() {
        fs::set_permissions(staging.path().join(relative), permissions.clone())
            .context("cannot preserve a restored directory's permissions")?;
    }
    fs::set_permissions(staging.path(), private_permissions())
        .context("cannot restrict the restored root directory")?;

    let staging_path = staging.keep();
    let mut cleanup = CleanupDirectory::new(staging_path);
    let previous = install_restored_directory(&mut cleanup, &target, force)?;
    cleanup.published();
    println!("Deployment restored to {}.", shown(&target));
    if let Some(previous) = previous {
        println!("Previous data kept at {}.", shown(&previous));
    }
    println!("Old sessions, invitations, and Worker tokens are now invalid.");
    println!("Every Local Computer must pair again.");
    println!(
        "Restored files are owned by the user running this command; if the service uses another user (UID 10001 in containers), restore ownership before starting."
    );
    println!(
        "Before starting the deployment, remove old Worker containers as described in docs/container.md#clean-up-orphan-workers; then start the deployment so it can create fresh Workers."
    );
    Ok(())
}

fn verify(from: &Path) -> Result<()> {
    let snapshot = absolute_normalized(from)?;
    reject_symlink_components(&snapshot)?;
    let verified = validate_snapshot(&snapshot)?;
    println!(
        "Snapshot verified: {} ({} files).",
        shown(&snapshot),
        verified.manifest.files.len()
    );
    Ok(())
}

fn validate_snapshot(snapshot: &Path) -> Result<VerifiedSnapshot> {
    ensure!(
        fs::symlink_metadata(snapshot)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false),
        "snapshot is not a directory"
    );
    let manifest = read_manifest(&snapshot.join(MANIFEST))?;
    validate_manifest(&manifest)?;
    let listed = listed_files(&manifest)?;
    let scan = scan_snapshot(snapshot)?;
    compare_files(&scan, &listed)?;
    for file in &manifest.files {
        verify_snapshot_file(snapshot, &scan, file)?;
    }
    Ok(VerifiedSnapshot { manifest, scan })
}

fn ensure_stopped(data: &Path) -> Result<()> {
    let spaces = data.join("spaces");
    let entries = match fs::read_dir(&spaces) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("cannot inspect deployment Spaces"),
    };
    for entry in entries {
        let entry = entry.context("cannot inspect a deployment Space")?;
        let path = entry.path();
        if !fs::symlink_metadata(&path)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        if neha_space::home::home_lock_held(&path)
            .map_err(|error| anyhow::anyhow!("cannot check whether a Space is running: {error}"))?
        {
            bail!(
                "Space {} is running; stop the deployment before backing it up, restoring it, or recovering an Account",
                shown(&path)
            );
        }
    }
    Ok(())
}

fn copy_tree(
    source: &Path,
    destination: &Path,
    relative: &Path,
    files: &mut Vec<ManifestFile>,
    skipped: &mut Vec<String>,
    directories: &mut Vec<(PathBuf, Permissions)>,
    allow_running: bool,
) -> Result<()> {
    let identity = directory_identity(source)?;
    let mut entries = fs::read_dir(source)
        .with_context(|| format!("cannot read data directory {}", shown(source)))?
        .collect::<std::io::Result<Vec<_>>>()
        .context("cannot read a data directory entry")?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        let source_path = entry.path();
        let relative_path = relative.join(&name);
        let metadata = fs::symlink_metadata(&source_path)
            .with_context(|| format!("cannot inspect data entry {}", shown(&source_path)))?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "data contains a symbolic link: {}",
            shown(&relative_path)
        );
        let relative_text = relative_text(&relative_path)?;
        ensure!(
            relative_text != MANIFEST,
            "data contains the reserved snapshot manifest name"
        );
        validate_relative_path(&relative_text)?;
        if !metadata.is_dir() && device_owned_file(&relative_path) {
            // The relay identity and invite token are device-kept, not
            // deployment state: a restored backup must not overwrite or copy
            // them, and a stopped deployment needs no --allow-running for this
            // skip. Skip before checking hard-link counts so an incomplete
            // temp cleanup beside a device-owned file never blocks a backup.
            skipped.push(relative_text);
            continue;
        }
        if metadata.is_file() {
            reject_hardlink(&metadata, &relative_path)?;
        }
        if !metadata.is_dir() && skipped_runtime_file(&name) {
            ensure!(
                allow_running,
                "deployment may be running ({}); stop it before backup or pass --allow-running to skip runtime files",
                shown(&relative_path)
            );
            skipped.push(relative_text);
            continue;
        }
        let destination_path = destination.join(&name);
        if metadata.is_dir() {
            create_private_directory(&destination_path)?;
            directories.push((
                destination_path.clone(),
                safe_permissions(&metadata.permissions()),
            ));
            copy_tree(
                &source_path,
                &destination_path,
                &relative_path,
                files,
                skipped,
                directories,
                allow_running,
            )?;
        } else if metadata.is_file() {
            let (size, sha256, mode) = copy_and_hash_file(&source_path, &destination_path, None)?;
            files.push(ManifestFile {
                path: relative_text,
                size,
                sha256,
                mode: Some(mode),
            });
        } else {
            bail!(
                "data contains an unsupported special file: {}",
                shown(&relative_path)
            );
        }
    }
    ensure_directory_unchanged(source, identity)?;
    Ok(())
}

fn copy_and_hash_file(
    source: &Path,
    destination: &Path,
    expected: Option<&ManifestFile>,
) -> Result<(u64, String, u32)> {
    let (mut input, metadata) = open_regular_file(source)?;
    if let Some(expected) = expected {
        ensure!(
            metadata.len() == expected.size,
            "snapshot file size changed: {}",
            shown(source)
        );
    }
    let mut output = create_private_file(destination)?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input
            .read(&mut buffer)
            .with_context(|| format!("cannot read data file {}", shown(source)))?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .with_context(|| format!("cannot write snapshot file {}", shown(destination)))?;
        hasher.update(&buffer[..count]);
        size += count as u64;
    }
    output
        .sync_all()
        .with_context(|| format!("cannot flush snapshot file {}", shown(destination)))?;
    drop(output);

    let sha256 = hex_digest(&hasher.finalize());
    if let Some(expected) = expected {
        ensure!(
            size == expected.size && sha256.eq_ignore_ascii_case(&expected.sha256),
            "snapshot file failed verification: {}",
            shown(source)
        );
    }
    Ok((size, sha256, normal_file_mode(&metadata)))
}

fn write_manifest(path: &Path, manifest: &Manifest) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(manifest).context("cannot encode the backup manifest")?;
    let mut file = create_private_file(path)?;
    file.write_all(&bytes)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .context("cannot write the backup manifest")
}

fn read_manifest(path: &Path) -> Result<Manifest> {
    let (mut file, _) = open_regular_file(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .context("cannot read the backup manifest")?;
    serde_json::from_slice(&bytes).context("the backup manifest is not valid manifest JSON")
}

fn validate_manifest(manifest: &Manifest) -> Result<()> {
    ensure!(
        manifest.format == FORMAT,
        "unsupported backup manifest format"
    );
    ensure!(
        !manifest.source.trim().is_empty(),
        "backup manifest has no source"
    );
    manifest
        .created_at
        .parse::<jiff::Timestamp>()
        .context("backup manifest has an invalid created_at timestamp")?;
    ensure!(
        manifest
            .files
            .iter()
            .any(|file| file.path == host_database_relative()),
        "backup manifest does not include {}",
        host_database_relative()
    );
    for file in &manifest.files {
        validate_relative_path(&file.path)?;
        ensure!(
            file.sha256.len() == 64 && file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "backup manifest has an invalid sha256 digest"
        );
        ensure!(
            file.mode.is_none_or(|mode| mode <= 0o777),
            "backup manifest has unsupported file mode bits"
        );
    }
    let mut skipped = std::collections::BTreeSet::new();
    for path in &manifest.skipped {
        validate_relative_path(path)?;
        ensure!(
            skipped.insert(path),
            "backup manifest lists a skipped file more than once"
        );
    }
    Ok(())
}

fn listed_files(manifest: &Manifest) -> Result<BTreeMap<String, &ManifestFile>> {
    let mut files = BTreeMap::new();
    for file in &manifest.files {
        ensure!(
            files.insert(file.path.clone(), file).is_none(),
            "backup manifest lists a file more than once"
        );
    }
    Ok(files)
}

fn scan_snapshot(root: &Path) -> Result<SnapshotScan> {
    let root_metadata = fs::symlink_metadata(root).context("cannot inspect the snapshot root")?;
    ensure!(root_metadata.is_dir(), "snapshot root is not a directory");
    let mut scan = SnapshotScan {
        files: BTreeMap::new(),
        directories: Vec::new(),
    };
    scan_directory(root, root, Path::new(""), &mut scan)?;
    Ok(scan)
}

fn scan_directory(
    root: &Path,
    directory: &Path,
    relative: &Path,
    scan: &mut SnapshotScan,
) -> Result<()> {
    let identity = directory_identity(directory)?;
    let mut entries = fs::read_dir(directory)
        .with_context(|| format!("cannot read snapshot directory {}", shown(directory)))?
        .collect::<std::io::Result<Vec<_>>>()
        .context("cannot read a snapshot directory entry")?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let path = entry.path();
        let relative_path = relative.join(entry.file_name());
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot inspect snapshot entry {}", shown(&path)))?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "snapshot contains a symbolic link: {}",
            shown(&relative_path)
        );
        let relative_text = relative_text(&relative_path)?;
        if relative_text == MANIFEST {
            ensure!(
                metadata.is_file() && path == root.join(MANIFEST),
                "snapshot manifest is not a regular file at the snapshot root"
            );
            continue;
        }
        validate_relative_path(&relative_text)?;
        if metadata.is_dir() {
            scan.directories
                .push((relative_text, safe_permissions(&metadata.permissions())));
            scan_directory(root, &path, &relative_path, scan)?;
        } else if metadata.is_file() {
            reject_hardlink(&metadata, &relative_path)?;
            ensure!(
                scan.files.insert(relative_text, metadata).is_none(),
                "snapshot contains a duplicate file path"
            );
        } else {
            bail!(
                "snapshot contains an unsupported special file: {}",
                shown(&relative_path)
            );
        }
    }
    ensure_directory_unchanged(directory, identity)?;
    Ok(())
}

fn compare_files(scan: &SnapshotScan, listed: &BTreeMap<String, &ManifestFile>) -> Result<()> {
    for path in listed.keys() {
        ensure!(
            scan.files.contains_key(path),
            "snapshot is missing a listed file: {}",
            escape_text(path)
        );
    }
    for path in scan.files.keys() {
        ensure!(
            listed.contains_key(path),
            "snapshot contains an unlisted file: {}",
            escape_text(path)
        );
    }
    Ok(())
}

fn verify_snapshot_file(snapshot: &Path, scan: &SnapshotScan, file: &ManifestFile) -> Result<()> {
    let path = snapshot.join(&file.path);
    let (mut input, metadata) = open_regular_file(&path)?;
    ensure!(
        metadata.len() == file.size,
        "snapshot file size does not match its manifest: {}",
        escape_text(&file.path)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let scanned = scan
            .files
            .get(&file.path)
            .context("snapshot file disappeared")?;
        ensure!(
            metadata.dev() == scanned.dev() && metadata.ino() == scanned.ino(),
            "snapshot file changed while it was being verified: {}",
            escape_text(&file.path)
        );
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input
            .read(&mut buffer)
            .with_context(|| format!("cannot read snapshot file {}", shown(&path)))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    ensure!(
        hex_digest(&hasher.finalize()).eq_ignore_ascii_case(&file.sha256),
        "snapshot file sha256 does not match its manifest: {}",
        escape_text(&file.path)
    );
    Ok(())
}

fn extract_snapshot(
    snapshot: &Path,
    scan: &SnapshotScan,
    manifest: &Manifest,
    staging: &Path,
) -> Result<Vec<(PathBuf, Permissions)>> {
    for (relative, _) in &scan.directories {
        create_private_directory(&staging.join(relative))?;
    }
    let mut file_permissions = Vec::with_capacity(manifest.files.len());
    for file in &manifest.files {
        let source = snapshot.join(&file.path);
        let destination = staging.join(&file.path);
        copy_and_hash_file(&source, &destination, Some(file))?;
        let metadata = fs::symlink_metadata(&source).context("cannot inspect snapshot file")?;
        if !transient_restored_file(&file.path) {
            let mode = file.mode.unwrap_or_else(|| normal_file_mode(&metadata));
            file_permissions.push((destination, permissions_for_mode(mode, &metadata)));
        }
    }
    Ok(file_permissions)
}

async fn invalidate_restored_credentials(root: &Path) -> Result<()> {
    neha_host::invalidate_restored_host_credentials(root)
        .await
        .context("cannot clear the restored Host credentials")?;
    let _ = fs::remove_file(
        root.join("host")
            .join(neha_host::types::OPERATOR_TOKEN_FILE),
    );
    let _ = fs::remove_file(root.join("host").join(neha_host::types::SETUP_TOKEN_FILE));
    let spaces = root.join("spaces");
    let spaces_metadata = match fs::symlink_metadata(&spaces) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("cannot inspect restored Spaces"),
    };
    ensure!(
        spaces_metadata.is_dir() && !spaces_metadata.file_type().is_symlink(),
        "restored spaces path is not a directory"
    );

    for entry in fs::read_dir(&spaces).context("cannot read restored Spaces")? {
        let entry = entry.context("cannot read a restored Space entry")?;
        let space = entry.path();
        let metadata = fs::symlink_metadata(&space).context("cannot inspect a restored Space")?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "restored Space is a symbolic link"
        );
        if !metadata.is_dir() {
            continue;
        }
        let space_id = entry.file_name();
        let space_id = space_id
            .to_str()
            .context("a restored Space has no identifier")?;
        neha_space::invalidate_restored_credentials(&space, Some(space_id))
            .await
            .with_context(|| format!("cannot invalidate restored Space {}", shown(&space)))?;
        remove_worker_tokens(&space.join("state").join("workers"))?;
    }
    Ok(())
}

fn remove_worker_tokens(directory: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("cannot inspect restored Worker state"),
    };
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "restored Worker state is not a directory"
    );
    for entry in fs::read_dir(directory).context("cannot read restored Worker state")? {
        let entry = entry.context("cannot read a restored Worker entry")?;
        if entry.path().extension() == Some("token".as_ref()) {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).context("cannot inspect a Worker token")?;
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "restored Worker token is not a regular file"
            );
            fs::remove_file(&path).context("cannot remove a restored Worker token")?;
        }
    }
    Ok(())
}

fn device_owned_file(path: &Path) -> bool {
    path == Path::new(RELAY_KEY_PATH)
        || path == Path::new(RELAY_TOKEN_PATH)
        || path == Path::new(P2P_KEY_PATH)
        || path == Path::new(P2P_PORT_PATH)
        || path == Path::new(P2P_PROFILE_PATH)
}

/// Keeps the target deployment's device-owned relay key and invite token across
/// a forced restore.
///
/// Backups deliberately omit both files; replacing the target without carrying
/// the existing values forward would silently change the computer's public
/// relay subdomain or lose its saved invite. When the target has no such file,
/// a snapshot copy carried by an older backup is removed so the restored data
/// never adopts another computer's identity or token.
fn preserve_existing_device_files(target: &Path, staging: &Path) -> Result<()> {
    let target_host = target.join("host");
    let existing_host = match fs::symlink_metadata(&target_host) {
        Ok(metadata) => {
            ensure!(
                !metadata.file_type().is_symlink(),
                "the existing host path is a symbolic link: {}",
                shown(&target_host)
            );
            ensure!(
                metadata.is_dir(),
                "the existing host path is not a directory: {}",
                shown(&target_host)
            );
            Some(target_host)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", shown(&target_host)));
        }
    };
    for relative in [
        RELAY_KEY_PATH,
        RELAY_TOKEN_PATH,
        P2P_KEY_PATH,
        P2P_PORT_PATH,
        P2P_PROFILE_PATH,
    ] {
        let name = Path::new(relative)
            .file_name()
            .expect("a device-owned file has a name");
        let existing = existing_host.as_ref().map(|host| host.join(name));
        let exists = match existing.as_deref() {
            Some(source) => match fs::symlink_metadata(source) {
                Ok(metadata) => {
                    ensure!(
                        !metadata.file_type().is_symlink(),
                        "the existing {} is a symbolic link: {}",
                        relative,
                        shown(source)
                    );
                    ensure!(
                        metadata.is_file(),
                        "the existing {} is not a regular file: {}",
                        relative,
                        shown(source)
                    );
                    Some(source)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(error).with_context(|| format!("cannot inspect {}", shown(source)));
                }
            },
            None => None,
        };
        let destination = staging.join(relative);
        match exists {
            Some(source) => {
                let host = staging.join("host");
                match fs::symlink_metadata(&host) {
                    Ok(metadata) => ensure!(
                        metadata.is_dir() && !metadata.file_type().is_symlink(),
                        "the restored host path is not a directory"
                    ),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        create_private_directory(&host)?;
                    }
                    Err(error) => {
                        return Err(error).context("cannot inspect the restored host directory");
                    }
                }
                match fs::symlink_metadata(&destination) {
                    Ok(metadata) => {
                        ensure!(
                            metadata.is_file() && !metadata.file_type().is_symlink(),
                            "the restored {relative} is not a regular file"
                        );
                        fs::remove_file(&destination)
                            .with_context(|| format!("cannot replace the restored {relative}"))?;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("cannot inspect the restored {relative}"));
                    }
                }
                let metadata = fs::symlink_metadata(source).context("cannot inspect file")?;
                let (_, _, mode) = copy_and_hash_file(source, &destination, None)?;
                fs::set_permissions(&destination, permissions_for_mode(mode, &metadata))
                    .with_context(|| {
                        format!("cannot preserve the existing {relative} permissions")
                    })?;
            }
            None => match fs::symlink_metadata(&destination) {
                Ok(metadata) => {
                    ensure!(
                        metadata.is_file() && !metadata.file_type().is_symlink(),
                        "the restored {relative} is not a regular file"
                    );
                    fs::remove_file(&destination)
                        .with_context(|| format!("cannot remove the restored {relative}"))?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot inspect the restored {relative}"));
                }
            },
        }
    }
    Ok(())
}

fn install_restored_directory(
    staging: &mut CleanupDirectory,
    target: &Path,
    force: bool,
) -> Result<Option<PathBuf>> {
    match target_state(target, false)? {
        TargetState::Absent | TargetState::Empty => {
            rename_over_empty(&staging.path, target)?;
            Ok(None)
        }
        TargetState::NonEmpty => {
            ensure!(force, "restore target is no longer empty");
            let previous = previous_restore_path(target)?;
            fs::rename(target, &previous)
                .with_context(|| format!("cannot preserve previous data at {}", shown(target)))?;
            if let Err(error) = fs::rename(&staging.path, target) {
                match fs::rename(&previous, target) {
                    Ok(()) => {}
                    Err(rollback) => {
                        bail!(
                            "cannot install restored data ({error}); rollback failed ({rollback}); previous data remains at {}",
                            shown(&previous)
                        );
                    }
                }
                return Err(error)
                    .context("cannot install restored data; previous data was restored");
            }
            Ok(Some(previous))
        }
    }
}

fn previous_restore_path(target: &Path) -> Result<PathBuf> {
    let stamp = utc_timestamp("%Y%m%dT%H%M%S%9fZ")?;
    let previous = sibling_with_suffix(target, &format!(".before-restore-{stamp}"))?;
    match fs::symlink_metadata(&previous) {
        Ok(_) => bail!("previous-data destination already exists"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(previous),
        Err(error) => Err(error).context("cannot inspect the previous-data destination"),
    }
}

fn target_state(target: &Path, require_writable: bool) -> Result<TargetState> {
    let parent = target.parent().context("target has no parent directory")?;
    let parent_metadata = fs::symlink_metadata(parent)
        .with_context(|| format!("target parent is not a directory: {}", shown(parent)))?;
    ensure!(parent_metadata.is_dir(), "target parent is not a directory");
    match fs::symlink_metadata(target) {
        Ok(metadata) => {
            ensure!(
                !metadata.file_type().is_symlink(),
                "target must not be a symbolic link"
            );
            ensure!(metadata.is_dir(), "target exists and is not a directory");
            if fs::read_dir(target)
                .with_context(|| format!("cannot read target directory {}", shown(target)))?
                .next()
                .is_some()
            {
                Ok(TargetState::NonEmpty)
            } else {
                #[cfg(unix)]
                if require_writable {
                    use std::os::unix::fs::PermissionsExt as _;
                    ensure!(
                        metadata.permissions().mode() & 0o222 != 0,
                        "target directory is not writable"
                    );
                }
                Ok(TargetState::Empty)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(TargetState::Absent),
        Err(error) => Err(error).context("cannot inspect the target directory"),
    }
}

fn rename_over_empty(source: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        fs::rename(source, target)
            .with_context(|| format!("cannot publish {} at {}", shown(source), shown(target)))
    }
    #[cfg(not(unix))]
    {
        if fs::symlink_metadata(target).is_ok() {
            fs::remove_dir(target).context("cannot remove the empty target directory")?;
        }
        if let Err(error) = fs::rename(source, target) {
            let _ = fs::create_dir(target);
            return Err(error).context("cannot publish the completed directory");
        }
        Ok(())
    }
}

fn absolute_normalized(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("cannot determine the current directory")?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("path escapes the filesystem root");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn reject_symlink_components(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => ensure!(
                !metadata.file_type().is_symlink(),
                "symbolic links are not allowed in this path: {}",
                shown(ancestor)
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot inspect path {}", shown(ancestor)));
            }
        }
    }
    Ok(())
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn host_database_relative() -> String {
    format!("host/{}", neha_host::HOST_DATABASE_FILE)
}

fn host_database_path(root: &Path) -> PathBuf {
    root.join("host").join(neha_host::HOST_DATABASE_FILE)
}

fn count_spaces(root: &Path) -> Result<u64> {
    let spaces = root.join("spaces");
    let metadata = match fs::symlink_metadata(&spaces) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error).context("cannot inspect the Spaces directory"),
    };
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "spaces is not a directory"
    );
    let mut count = 0;
    for entry in fs::read_dir(&spaces).context("cannot read the Spaces directory")? {
        let entry = entry.context("cannot read a Space entry")?;
        let metadata =
            fs::symlink_metadata(entry.path()).context("cannot inspect a Space directory")?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "spaces contains a symbolic link"
        );
        if metadata.is_dir() {
            count += 1;
        }
    }
    Ok(count)
}

fn sibling_with_suffix(target: &Path, suffix: &str) -> Result<PathBuf> {
    let parent = target.parent().context("target has no parent directory")?;
    let mut name: OsString = target
        .file_name()
        .context("target has no directory name")?
        .to_os_string();
    name.push(suffix);
    Ok(parent.join(name))
}

fn validate_relative_path(path: &str) -> Result<()> {
    ensure!(!path.is_empty(), "manifest contains an empty file path");
    ensure!(
        !path.contains('\\') && !path.contains('\0'),
        "manifest contains an unsafe file path"
    );
    ensure!(
        path.split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".."),
        "manifest file paths must be normalized relative paths"
    );
    ensure!(
        !Path::new(path).is_absolute(),
        "manifest file paths must be relative"
    );
    ensure!(
        path.split('/').next().is_some_and(|first| {
            let bytes = first.as_bytes();
            !(bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
        }),
        "manifest file paths must not name a drive"
    );
    ensure!(
        Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_))),
        "manifest file paths must not contain traversal components"
    );
    ensure!(path != MANIFEST, "the manifest must not list itself");
    Ok(())
}

fn relative_text(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                parts.push(
                    part.to_str()
                        .context("a data file path is not valid UTF-8")?,
                );
            }
            _ => bail!("a data file path is not relative"),
        }
    }
    Ok(parts.join("/"))
}

fn skipped_runtime_file(name: &std::ffi::OsStr) -> bool {
    Path::new(name).extension() == Some("sock".as_ref())
        || Path::new(name).extension() == Some("pid".as_ref())
}

fn worker_token_path(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next() == Some("spaces")
        && parts.next().is_some()
        && parts.next() == Some("state")
        && parts.next() == Some("workers")
        && parts.next().is_some_and(|name| name.ends_with(".token"))
        && parts.next().is_none()
}

fn transient_restored_file(path: &str) -> bool {
    if worker_token_path(path) {
        return true;
    }
    let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name == "neha-1.sqlite3" {
        return true;
    }
    ["-wal", "-shm", "-journal"].iter().any(|suffix| {
        name.strip_suffix(suffix)
            .is_some_and(|stem| stem.ends_with(".db") || stem.ends_with(".sqlite3"))
    })
}

fn remove_directory_tree(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return;
        };
        if metadata.is_dir() {
            let permissions = Permissions::from_mode(metadata.permissions().mode() | 0o700);
            let _ = fs::set_permissions(path, permissions);
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    remove_directory_tree(&entry.path());
                }
            }
            let _ = fs::remove_dir(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = fs::remove_dir_all(path);
    }
}

fn open_regular_file(path: &Path) -> Result<(File, fs::Metadata)> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect file {}", shown(path)))?;
    ensure!(metadata.is_file(), "not a regular file: {}", shown(path));
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .with_context(|| format!("cannot open file {}", shown(path)))?;
    let opened = file
        .metadata()
        .with_context(|| format!("cannot inspect opened file {}", shown(path)))?;
    ensure!(opened.is_file(), "not a regular file: {}", shown(path));
    reject_hardlink(&opened, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        ensure!(
            opened.dev() == metadata.dev() && opened.ino() == metadata.ino(),
            "file changed while it was being opened: {}",
            shown(path)
        );
    }
    Ok((file, opened))
}

fn create_private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("cannot create private file {}", shown(path)))
}

fn create_private_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("cannot create private directory {}", shown(path)))
}

fn safe_permissions(permissions: &Permissions) -> Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        Permissions::from_mode(permissions.mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        permissions.clone()
    }
}

fn private_permissions() -> Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        Permissions::from_mode(0o700)
    }
    #[cfg(not(unix))]
    {
        // Windows has no mode bits. Reuse the current directory's permissions
        // so the same private-directory helper stays a no-op there.
        fs::metadata(".")
            .expect("the current directory is readable")
            .permissions()
    }
}

fn normal_file_mode(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0o600
    }
}

fn permissions_for_mode(mode: u32, metadata: &fs::Metadata) -> Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = metadata;
        Permissions::from_mode(mode)
    }
    #[cfg(not(unix))]
    {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        permissions
    }
}

fn reject_hardlink(metadata: &fs::Metadata, path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        ensure!(
            metadata.nlink() == 1,
            "hard-linked files are not allowed: {}",
            shown(path)
        );
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, path);
    }
    Ok(())
}

fn directory_identity(path: &Path) -> Result<Option<(u64, u64)>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        let directory = options
            .open(path)
            .with_context(|| format!("cannot open directory {}", shown(path)))?;
        let metadata = directory
            .metadata()
            .with_context(|| format!("cannot inspect opened directory {}", shown(path)))?;
        ensure!(metadata.is_dir(), "not a directory: {}", shown(path));
        Ok(Some((metadata.dev(), metadata.ino())))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn ensure_directory_unchanged(path: &Path, identity: Option<(u64, u64)>) -> Result<()> {
    if identity.is_some() {
        ensure!(
            directory_identity(path)? == identity,
            "directory changed while it was being read: {}",
            shown(path)
        );
    }
    Ok(())
}

fn utc_timestamp(format: &str) -> Result<String> {
    Ok(jiff::ZonedDateTime::now()
        .with_time_zone(jiff::tz::TimeZone::UTC)
        .strftime(format)
        .to_string())
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn shown(path: &Path) -> String {
    escape_text(&path.display().to_string())
}

#[cfg(test)]
mod tests;
