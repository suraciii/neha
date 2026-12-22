//! The private files one action's `secret_files` are delivered in.

#[cfg(unix)]
use std::path::Path;

#[cfg(unix)]
use super::super::FILE_MODE;
#[cfg(target_os = "linux")]
use super::sandbox::sealed_secret;
#[cfg(windows)]
use super::script::TemporaryScript;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd as _;

/// The fixed sandbox directory one action's secret files are mounted in.
///
/// It is created after the sandbox's own `/tmp` tmpfs, so the files exist only
/// inside that sandbox and disappear with it.
#[cfg(target_os = "linux")]
pub(super) const SECRET_DIR: &str = "/tmp/neha-secrets";

/// The name the anonymous file holding one secret's bytes carries.
#[cfg(target_os = "linux")]
pub(super) const SECRET_MEMFD_NAME: &std::ffi::CStr = c"neha-secret";

/// The private files one action's `secret_files` are delivered in.
///
/// Each pair is written to its own file, readable only by its owner
/// ([`FILE_MODE`]), and the shell sees `VAR=<path>`. A bubblewrap shell gets
/// anonymous in-memory files that exist only inside its sandbox; every other
/// shell gets files on disk under a guard this type owns, so the command's
/// exit always removes them: a private directory, or the Windows files that
/// unlink themselves.
#[derive(Default)]
pub(super) struct SecretFiles {
    /// Environment entries naming the files, as the shell must see them.
    pub(super) env: Vec<(String, String)>,
    /// The private directory this guard created, when it created one.
    #[cfg(unix)]
    #[allow(dead_code)] // Held only so its `Drop` removes the files.
    directory: Option<tempfile::TempDir>,
    /// The anonymous files a bubblewrap shell's secret bytes live in.
    ///
    /// Their descriptors are passed to `--ro-bind-data` as they are: the
    /// parent's numbers are what bubblewrap reads, so the child never renumbers
    /// a descriptor and cannot collide with one the spawn itself opened. The
    /// files stay open until the child that starts bubblewrap exists.
    #[cfg(target_os = "linux")]
    pub(super) sealed: Vec<std::fs::File>,
    /// The Windows files, which unlink themselves when the guard drops.
    #[cfg(windows)]
    _files: Vec<TemporaryScript>,
}

/// The name one delivered file carries in its private directory.
///
/// The environment variable carries the only name a command needs, so the file
/// name stays fixed and no Vault entry can steer a path.
pub(super) fn secret_file_name(index: usize) -> String {
    format!("secret-{index}")
}

/// Writes each entry to its own private file under a new `0700` directory.
#[cfg(unix)]
impl SecretFiles {
    pub(super) fn host(entries: &[(String, String)]) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt as _;

        if entries.is_empty() {
            return Ok(Self::default());
        }
        let directory = tempfile::Builder::new()
            .prefix("neha-secrets-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|error| format!("cannot create the secret file directory: {error}"))?;
        let env = write_secret_files(directory.path(), entries)?;
        Ok(Self {
            env,
            directory: Some(directory),
            ..Self::default()
        })
    }

    /// Creates one anonymous read-only file per entry and names the sandbox
    /// path each is mounted at.
    ///
    /// No host directory holds the bytes: bubblewrap copies each anonymous file
    /// into the sandbox's own `/tmp` and closes the descriptor during setup, so
    /// a descriptor that a bubblewrap bug did leak would name a sealed file, not
    /// a directory the command could walk out of.
    #[cfg(target_os = "linux")]
    pub(super) fn sandboxed(entries: &[(String, String)]) -> Result<Self, String> {
        let mut sealed = Vec::with_capacity(entries.len());
        for (_, contents) in entries {
            sealed.push(sealed_secret(contents.as_bytes())?);
        }
        let env = entries
            .iter()
            .enumerate()
            .map(|(index, (variable, _))| {
                (
                    variable.clone(),
                    format!("{SECRET_DIR}/{}", secret_file_name(index)),
                )
            })
            .collect();
        Ok(Self {
            env,
            sealed,
            ..Self::default()
        })
    }

    /// The descriptors bubblewrap reads, in the order the environment names
    /// them.
    #[cfg(target_os = "linux")]
    pub(super) fn fds(&self) -> Vec<libc::c_int> {
        self.sealed.iter().map(|file| file.as_raw_fd()).collect()
    }
}

/// Writes each entry to its own file under `directory` and returns the
/// environment entries naming them.
#[cfg(unix)]
fn write_secret_files(
    directory: &Path,
    entries: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let mut env = Vec::with_capacity(entries.len());
    for (index, (variable, contents)) in entries.iter().enumerate() {
        let path = directory.join(secret_file_name(index));
        write_secret_file(&path, contents)?;
        let path = path
            .to_str()
            .ok_or_else(|| "the secret file path is not valid UTF-8".to_owned())?;
        env.push((variable.clone(), path.to_owned()));
    }
    Ok(env)
}

#[cfg(unix)]
fn write_secret_file(path: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)
        .map_err(|error| format!("cannot create a secret file: {error}"))?;
    file.write_all(contents.as_bytes())
        .map_err(|error| format!("cannot write a secret file: {error}"))?;
    Ok(())
}

/// Writes each entry to a private file in the Windows temporary directory.
#[cfg(windows)]
impl SecretFiles {
    fn windows(entries: &[(String, String)]) -> Result<Self, String> {
        let mut files = Vec::with_capacity(entries.len());
        let mut env = Vec::with_capacity(entries.len());
        for (index, (variable, contents)) in entries.iter().enumerate() {
            let file = TemporaryScript::create(&secret_file_name(index), contents.as_bytes())?;
            let Some(path) = file.path().to_str() else {
                return Err("the secret file path is not valid UTF-8".to_owned());
            };
            env.push((variable.clone(), path.to_owned()));
            files.push(file);
        }
        Ok(Self { env, _files: files })
    }
}

/// Writes the entries where a shell without a sandbox reads them.
#[cfg(unix)]
pub(super) fn host_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::host(entries)
}

/// Writes the entries where a shell without a sandbox reads them.
#[cfg(windows)]
pub(super) fn host_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::windows(entries)
}

/// Writes the entries where a bubblewrap shell reads them.
///
/// Only Linux builds a bubblewrap Hosted sandbox; another platform keeps the
/// values as host paths because its Hosted branch never runs.
#[cfg(all(unix, not(target_os = "linux")))]
pub(super) fn sandbox_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::host(entries)
}

/// Writes the entries where a bubblewrap shell reads them.
#[cfg(windows)]
pub(super) fn sandbox_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::windows(entries)
}
