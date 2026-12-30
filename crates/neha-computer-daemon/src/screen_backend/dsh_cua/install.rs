//! Installation layout and one-time integrity verification for the DSH CUA
//! helper under `<computer_home>/dsh-cua/<version>/`.
//!
//! The Electron installer (or `eng/dsh-cua/install.*`) writes a `SHA256SUMS`
//! receipt listing every installed file as `<64 lowercase hex>  <relative
//! POSIX path>` in byte order. The daemon verifies that receipt once per
//! process and caches the result: a tool call never re-scans the tree.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use super::protocol::{NativeError, VERSION};

/// The macOS signed bundle's helper executable, relative to the install root.
pub(crate) const MACOS_HELPER: &str = "DSH Computer Use.app/Contents/MacOS/dsh-cua-native";
/// The Windows helper executable, relative to the install root.
pub(crate) const WINDOWS_HELPER: &str = "dsh-cua-windows.exe";

/// The helper executable's relative path on this platform.
#[must_use]
pub(crate) const fn helper_relative_path() -> &'static str {
    if cfg!(target_os = "macos") || (cfg!(test) && cfg!(unix)) {
        MACOS_HELPER
    } else {
        WINDOWS_HELPER
    }
}

/// One verified file entry in an installation receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptFile {
    /// The install-root-relative POSIX path.
    pub path: String,
    /// The expected lowercase SHA-256 hex digest.
    pub sha256: String,
}

/// The verified identity of one installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Verified {
    /// The SHA-256 of the helper executable, used as the helper's runtime key.
    pub runtime_key: String,
}

/// One candidate DSH CUA installation and its cached verification result.
pub(crate) struct Install {
    root: PathBuf,
    verified: OnceCell<Result<Verified, String>>,
}

impl Install {
    /// Names a candidate installation root without touching the filesystem.
    #[must_use]
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            verified: OnceCell::new(),
        }
    }

    /// The helper executable path inside this installation.
    #[must_use]
    pub(crate) fn helper_path(&self) -> PathBuf {
        self.root.join(helper_relative_path())
    }

    /// Verifies this installation once and caches the outcome for the process.
    pub(crate) async fn verified(&self) -> Result<Verified, String> {
        self.verified
            .get_or_init(|| async {
                verify_root(&self.root, helper_relative_path())
                    .await
                    .map_err(|error| error.to_message())
            })
            .await
            .clone()
    }
}

/// Returns whether this platform prefers the DSH CUA native helper over the
/// older `agent-desktop` CLI.
///
/// macOS (both architectures) and Windows x64 have pinned helpers; Linux and
/// Windows ARM64 keep the existing `agent-desktop` fallback.
#[must_use]
pub(crate) const fn supported_platform() -> bool {
    cfg!(target_os = "macos") || cfg!(all(windows, target_arch = "x86_64"))
}

/// Returns the standard install root under one Computer configuration
/// directory.
#[must_use]
pub(crate) fn install_root(config: &Path) -> PathBuf {
    config.join("dsh-cua").join(VERSION)
}

/// Parses a `SHA256SUMS` receipt: one `<64 hex>  <relative path>` per line.
///
/// Empty trailing lines are ignored; a malformed line, an absolute path, a
/// path escaping the root, or a duplicate path refuses the whole receipt.
pub(crate) fn parse_sha256sums(text: &str) -> Result<Vec<ReceiptFile>, NativeError> {
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let number = index + 1;
        if line.len() < 67 {
            return Err(invalid_receipt(format!(
                "SHA256SUMS line {number} is too short"
            )));
        }
        let (hash, rest) = line.split_at(64);
        let Some(path) = rest.strip_prefix("  ") else {
            return Err(invalid_receipt(format!(
                "SHA256SUMS line {number} must separate the hash with two spaces"
            )));
        };
        if !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid_receipt(format!(
                "SHA256SUMS line {number} does not carry a lowercase SHA-256"
            )));
        }
        check_relative(path, number)?;
        if !seen.insert(path.to_owned()) {
            return Err(invalid_receipt(format!(
                "SHA256SUMS lists {path:?} more than once"
            )));
        }
        files.push(ReceiptFile {
            path: path.to_owned(),
            sha256: hash.to_owned(),
        });
    }
    if files.is_empty() {
        return Err(invalid_receipt("SHA256SUMS lists no files"));
    }
    Ok(files)
}

/// Parses the Windows `cua-helper.json` file digest map as a fallback receipt.
///
/// The helper manifest's `files` object maps install-relative paths to
/// lowercase SHA-256 digests.
pub(crate) fn parse_cua_helper(text: &str) -> Result<Vec<ReceiptFile>, NativeError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| invalid_receipt("cua-helper.json is not valid JSON"))?;
    let files = value
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_receipt("cua-helper.json carries no files map"))?;
    if files.is_empty() {
        return Err(invalid_receipt("cua-helper.json lists no files"));
    }
    let mut entries = Vec::with_capacity(files.len());
    for (index, (path, digest)) in files.iter().enumerate() {
        check_relative(path, index + 1)?;
        let digest = digest
            .as_str()
            .filter(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .ok_or_else(|| {
                invalid_receipt(format!(
                    "cua-helper.json has an invalid digest for {path:?}"
                ))
            })?;
        entries.push(ReceiptFile {
            path: path.clone(),
            sha256: digest.to_owned(),
        });
    }
    Ok(entries)
}

fn invalid_receipt(message: impl Into<String>) -> NativeError {
    NativeError::refused("NATIVE_STARTUP", message.into())
}

fn check_relative(path: &str, number: usize) -> Result<(), NativeError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || Path::new(path).components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::CurDir))
    {
        return Err(invalid_receipt(format!(
            "receipt line {number} names an unsafe path {path:?}"
        )));
    }
    Ok(())
}

/// Validates a receipt once and returns the executable's runtime key.
///
/// This reads every listed file once. The caller caches the outcome, so the
/// cost is paid at daemon startup rather than on every tool call.
pub(crate) async fn verify_root(root: &Path, executable: &str) -> Result<Verified, NativeError> {
    let receipt_path = root.join("SHA256SUMS");
    let files = match tokio::fs::read_to_string(&receipt_path).await {
        Ok(text) => parse_sha256sums(&text)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && cfg!(windows) => {
            let helper = tokio::fs::read_to_string(root.join("cua-helper.json"))
                .await
                .map_err(|_| {
                    invalid_receipt("the installation has no SHA256SUMS or cua-helper.json")
                })?;
            parse_cua_helper(&helper)?
        }
        Err(_) => {
            return Err(invalid_receipt(
                "the installation has no readable SHA256SUMS receipt",
            ));
        }
    };
    let mut runtime_key = None;
    for file in &files {
        let path = root.join(file.path.split('/').collect::<PathBuf>());
        let metadata = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| invalid_receipt(format!("installed file {:?} is missing", file.path)))?;
        if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
            return Err(invalid_receipt(format!(
                "installed file {:?} is not a bounded regular file",
                file.path
            )));
        }
        let digest = sha256_file(&path).await?;
        if digest != file.sha256 {
            return Err(invalid_receipt(format!(
                "installed file {:?} does not match SHA256SUMS",
                file.path
            )));
        }
        if file.path == executable {
            runtime_key = Some(digest);
        }
    }
    let runtime_key = runtime_key.ok_or_else(|| {
        invalid_receipt(format!(
            "SHA256SUMS does not list the helper executable {executable:?}"
        ))
    })?;
    Ok(Verified { runtime_key })
}

async fn sha256_file(path: &Path) -> Result<String, NativeError> {
    use tokio::io::AsyncReadExt as _;
    let mut file = tokio::fs::File::open(path).await.map_err(|_| {
        NativeError::refused("NATIVE_STARTUP", "cannot read an installed helper file")
    })?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).await.map_err(|_| {
            NativeError::refused("NATIVE_STARTUP", "cannot read an installed helper file")
        })?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    let digest = hash.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Returns the current effective Unix user id without calling unsafe code.
///
/// A private temporary directory created by this process belongs to this
/// process's effective uid on every Unix platform, so its owner is the uid
/// the helper runtime directory must match.
#[cfg(unix)]
pub(crate) fn current_uid() -> Result<u32, String> {
    use std::os::unix::fs::MetadataExt as _;
    let dir = tempfile::Builder::new()
        .prefix("neha-uid-")
        .tempdir_in(std::env::temp_dir())
        .map_err(|error| format!("cannot determine the current user: {error}"))?;
    let metadata = std::fs::metadata(dir.path())
        .map_err(|error| format!("cannot determine the current user: {error}"))?;
    Ok(metadata.uid())
}

/// Ensures the Neha-owned runtime directory exists with owner-only mode and
/// verifies its ownership and permissions.
#[cfg(unix)]
pub(crate) fn ensure_runtime_directory(directory: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let uid = current_uid()?;
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir()
                || metadata.uid() != uid
                || (metadata.mode() & 0o777) != 0o700
            {
                return Err(format!(
                    "the native runtime directory {} must be an owner-only directory owned by this user",
                    directory.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(directory)
                .map_err(|error| format!("cannot create the native runtime directory: {error}"))?;
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("cannot secure the native runtime directory: {error}"))?;
            let metadata = std::fs::symlink_metadata(directory)
                .map_err(|error| format!("cannot verify the native runtime directory: {error}"))?;
            if !metadata.file_type().is_dir()
                || metadata.uid() != uid
                || (metadata.mode() & 0o777) != 0o700
            {
                return Err(
                    "the native runtime directory could not be verified as owner-only".to_owned(),
                );
            }
            Ok(())
        }
        Err(error) => Err(format!(
            "cannot inspect the native runtime directory: {error}"
        )),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    fn write_install(root: &Path, files: &[(&str, &[u8])]) -> String {
        let mut receipt = String::new();
        for (rel, bytes) in files {
            let path = root.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            let hash: String = Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            receipt.push_str(&format!("{hash}  {rel}\n"));
        }
        fs::write(root.join("SHA256SUMS"), &receipt).unwrap();
        receipt
    }

    #[test]
    fn a_sha256sums_receipt_parses_and_refuses_unsafe_or_malformed_lines() {
        let hash = "a".repeat(64);
        let parsed = parse_sha256sums(&format!(
            "{hash}  DSH Computer Use.app/Contents/MacOS/dsh-cua-native\n{hash}  cua-helper.json\n"
        ))
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0].path,
            "DSH Computer Use.app/Contents/MacOS/dsh-cua-native"
        );
        for bad in [
            "short\n",
            &format!("{hash} cua-helper.json\n"),
            &format!("{}  ../escape\n", hash),
            &format!("{}  /absolute\n", hash),
            &format!("{}  dir\\file\n", hash),
            &format!("{}  ./local\n", hash),
            &format!("{}  dup\n{}  dup\n", hash, hash),
            "ZZZZ  file\n",
        ] {
            assert!(
                parse_sha256sums(bad).is_err(),
                "receipt should be refused: {bad:?}"
            );
        }
    }

    #[test]
    fn a_windows_helper_manifest_serves_as_a_fallback_receipt() {
        let hash = "b".repeat(64);
        let files = parse_cua_helper(&format!(
            r#"{{"schemaVersion":1,"files":{{"dsh-cua-windows.exe":"{hash}","CuaProtocol.dll":"{hash}"}}}}"#
        ))
        .unwrap();
        assert_eq!(files.len(), 2);
        assert!(parse_cua_helper(r#"{"files":{}}"#).is_err());
        assert!(parse_cua_helper(r#"{"files":{"dsh-cua-windows.exe":"bad"}}"#).is_err());
    }

    #[tokio::test]
    async fn verification_caches_success_and_detects_damage() {
        let root = tempfile::tempdir().unwrap();
        let exe_bytes = b"#!/bin/sh\nexit 0\n";
        let receipt = write_install(
            root.path(),
            &[
                (MACOS_HELPER, exe_bytes),
                ("cua-helper.json", b"{\"schemaVersion\":2}"),
            ],
        );
        let expected: String = Sha256::digest(exe_bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert!(receipt.contains(&expected));

        let install = Install::new(root.path().to_owned());
        let verified = install.verified().await.expect("a valid install verifies");
        assert_eq!(verified.runtime_key, expected);

        // The result is cached: damage after the first verification does not
        // change the answer or re-scan the tree on every call.
        fs::write(root.path().join(MACOS_HELPER), b"tampered").unwrap();
        assert_eq!(install.verified().await.unwrap(), verified);

        // A fresh candidate sees the damage and refuses.
        let fresh = Install::new(root.path().to_owned());
        let error = fresh.verified().await.unwrap_err();
        assert!(error.contains("does not match"), "{error}");
    }

    #[tokio::test]
    async fn a_missing_or_incomplete_install_is_refused_before_running() {
        let root = tempfile::tempdir().unwrap();
        let error = verify_root(root.path(), MACOS_HELPER).await.unwrap_err();
        assert_eq!(error.code, "NATIVE_STARTUP");

        // The executable must be listed; an unrelated receipt is not enough.
        let _ = write_install(root.path(), &[("cua-helper.json", b"{}")]);
        let error = verify_root(root.path(), MACOS_HELPER).await.unwrap_err();
        assert!(error.to_message().contains("does not list"), "{error}");

        // A symlink instead of a regular file is refused.
        let root = tempfile::tempdir().unwrap();
        let _ = write_install(root.path(), &[("cua-helper.json", b"{}")]);
        let target = root.path().join("target");
        fs::write(&target, b"x").unwrap();
        #[cfg(unix)]
        {
            let link = root.path().join(MACOS_HELPER);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
        }
        // Recompute a receipt listing the symlink path with the target bytes.
        let hash: String = Sha256::digest(b"x")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        fs::write(
            root.path().join("SHA256SUMS"),
            format!("{hash}  {MACOS_HELPER}\n"),
        )
        .unwrap();
        assert!(verify_root(root.path(), MACOS_HELPER).await.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_runtime_directory_is_owner_only_and_private() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("neha-dsh-cua-test");
        ensure_runtime_directory(&dir).unwrap();
        let metadata = fs::symlink_metadata(&dir).unwrap();
        assert!(metadata.is_dir());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);

        // An overly permissive directory is refused, not quietly changed.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(ensure_runtime_directory(&dir).is_err());
    }
}
