//! The Desktop-managed office Python environment, discovered read-only.
//!
//! The Desktop's background installer prepares an isolated venv under
//! `<machine_home>/.neha/runtime/office/`, installs its managed Python under
//! `<machine_home>/.neha/runtime/python/`, and writes `runtime-receipt.json`
//! only after its smoke test passed. The Space never launches that interpreter
//! itself; it only tells a Bot the verified path through the Computer's
//! greeting.
//!
//! The one deliberate exception to staying inside `office/` after
//! canonicalization is a symlink to the managed interpreter under
//! `<machine_home>/.neha/runtime/python/`: a standard POSIX uv venv links
//! `office/bin/python` there. Every other target outside `office/` (including
//! `/bin/sh`, a file in the machine home, or anything else under `runtime/`)
//! stays refused.
//!
//! The probe is fail-closed and never writes or reports an error: a missing,
//! malformed, unverifiable, or escaping receipt simply yields `None`.

use std::path::{Component, Path, PathBuf};

/// The home-relative directory holding the Desktop-managed runtime.
pub const RUNTIME_DIR: &str = ".neha/runtime";

/// The home-relative directory holding the managed office environment.
pub const OFFICE_RUNTIME_DIR: &str = ".neha/runtime/office";

/// The runtime-relative directory holding the managed Python installations.
///
/// A standard POSIX uv venv links `office/bin/python` to an interpreter under
/// this directory, so a verified interpreter may resolve there; nothing else
/// outside the office directory is accepted.
pub const MANAGED_PYTHON_DIR: &str = "python";

/// The receipt the Desktop installer writes once the environment verified.
pub const RECEIPT_FILE: &str = "runtime-receipt.json";

/// The only receipt schema this build understands.
const RECEIPT_SCHEMA_VERSION: u32 = 1;

/// The receipt fields the probe checks.
///
/// The Desktop also records `packages` and `verifiedAt`; unknown fields are
/// ignored so a newer installer can add detail without hiding an otherwise
/// valid environment.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeReceipt {
    schema_version: u32,
    manifest_digest: String,
    python_rel_path: String,
}

/// Returns the verified managed office Python interpreter under `home`.
///
/// The receipt must declare schema version 1 and a non-empty manifest digest,
/// and its relative Python path must have only ordinary components and stay
/// inside `home/.neha/runtime/office`. The joined path must name a regular file
/// that exists after canonicalization and is executable on Unix. After
/// canonicalization the interpreter must still be strictly inside either the
/// office environment or the managed Python installation directory under
/// `home/.neha/runtime/` (the POSIX uv venv symlink exception). Any failure
/// along the way returns `None`.
#[must_use]
pub fn office_python(home: &Path) -> Option<PathBuf> {
    let canonical_home = std::fs::canonicalize(home).ok()?;
    let runtime_root = home.join(RUNTIME_DIR);
    let office_root = runtime_root.join("office");
    // Every managed root is a real directory, not a symlink to another
    // location under the home or runtime. Only the interpreter inside the
    // office environment may link to the managed Python installation.
    if !real_directory(&runtime_root) {
        return None;
    }
    let canonical_runtime = std::fs::canonicalize(&runtime_root).ok()?;
    if canonical_runtime != canonical_home.join(RUNTIME_DIR) {
        return None;
    }
    if !real_directory(&office_root) {
        return None;
    }
    let canonical_root = std::fs::canonicalize(&office_root).ok()?;
    if canonical_root != canonical_runtime.join("office") {
        return None;
    }
    let receipt = std::fs::read_to_string(office_root.join(RECEIPT_FILE)).ok()?;
    let receipt: RuntimeReceipt = serde_json::from_str(&receipt).ok()?;
    if receipt.schema_version != RECEIPT_SCHEMA_VERSION || receipt.manifest_digest.trim().is_empty()
    {
        return None;
    }
    let relative = safe_relative_path(&receipt.python_rel_path)?;
    let joined = office_root.join(relative);
    if !joined.starts_with(&office_root) || joined == office_root {
        return None;
    }

    let canonical_python = std::fs::canonicalize(&joined).ok()?;
    let in_office =
        canonical_python.starts_with(&canonical_root) && canonical_python != canonical_root;
    // A standard POSIX uv venv links the office interpreter to a managed
    // Python under `runtime/python/`; accept only that directory, never the
    // rest of the runtime or anything outside it.
    let python_root = runtime_root.join(MANAGED_PYTHON_DIR);
    let in_managed_python = real_directory(&python_root)
        && std::fs::canonicalize(&python_root)
            .ok()
            .is_some_and(|python_root| {
                python_root == canonical_runtime.join(MANAGED_PYTHON_DIR)
                    && canonical_python.starts_with(&python_root)
                    && canonical_python != python_root
            });
    if !in_office && !in_managed_python {
        return None;
    }
    let metadata = std::fs::metadata(&canonical_python).ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    // Return the path through the office environment rather than the
    // canonical target: invoking a venv's `bin/python` (a symlink to the
    // managed interpreter) is what makes CPython discover `pyvenv.cfg` and
    // the installed office packages. `absolute` keeps that spelling while
    // still reporting an absolute path.
    std::path::absolute(&joined).ok()
}

/// Whether `path` exists as a real directory, never a symbolic link.
fn real_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_dir() && !metadata.file_type().is_symlink())
        .unwrap_or(false)
}

/// Returns the relative interpreter path when every component is a normal name.
///
/// Absolute paths, Windows prefixes, `.`, `..`, and empty paths are refused
/// before touching the filesystem, so a receipt can never point outside its
/// office directory lexically.
fn safe_relative_path(raw: &str) -> Option<&Path> {
    let path = Path::new(raw);
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    // `Path::components` folds an interior `.` away, so reject dot segments
    // in the raw spelling on both separators before inspecting components.
    if raw
        .split(['/', '\\'])
        .any(|part| part == "." || part == "..")
    {
        return None;
    }
    let mut has_name = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_name = true,
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return None,
        }
    }
    has_name.then_some(path)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use super::{MANAGED_PYTHON_DIR, OFFICE_RUNTIME_DIR, RECEIPT_FILE, RUNTIME_DIR, office_python};

    fn home_fixture() -> (tempfile::TempDir, PathBuf) {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        std::fs::create_dir_all(home.join(OFFICE_RUNTIME_DIR).join("bin")).unwrap();
        (fixture, home)
    }

    fn write_receipt(home: &Path, receipt: &str) {
        let office = home.join(OFFICE_RUNTIME_DIR);
        std::fs::write(office.join(RECEIPT_FILE), receipt).unwrap();
    }

    fn receipt(schema_version: serde_json::Value, digest: Option<&str>, path: &str) -> String {
        let mut value = serde_json::json!({
            "schemaVersion": schema_version,
            "pythonRelPath": path,
            "packages": [
                { "name": "python-docx", "version": "1.1.2" }
            ],
            "verifiedAt": "2026-12-19T00:00:00Z",
        });
        if let Some(digest) = digest {
            value["manifestDigest"] = serde_json::Value::String(digest.to_owned());
        }
        serde_json::to_string(&value).unwrap()
    }

    fn valid_receipt(path: &str) -> String {
        receipt(serde_json::json!(1), Some("0123456789abcdef"), path)
    }

    #[cfg(unix)]
    fn executable(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(not(unix))]
    fn executable(_path: &Path) {}

    #[test]
    fn a_verified_receipt_returns_the_managed_interpreter_inside_the_runtime() {
        let (_fixture, home) = home_fixture();
        let python = home.join(OFFICE_RUNTIME_DIR).join("bin/python");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);
        write_receipt(&home, &valid_receipt("bin/python"));

        let found = office_python(&home).expect("a verified receipt resolves its interpreter");
        assert_eq!(found, std::path::absolute(&python).unwrap());

        // The Windows venv layout resolves through the same relative join.
        let windows = home.join(OFFICE_RUNTIME_DIR).join("Scripts/python.exe");
        std::fs::create_dir_all(windows.parent().unwrap()).unwrap();
        std::fs::write(&windows, "MZ").unwrap();
        executable(&windows);
        write_receipt(&home, &valid_receipt("Scripts/python.exe"));
        assert_eq!(
            office_python(&home),
            Some(std::path::absolute(&windows).unwrap())
        );

        // A symlink that stays inside the office root resolves to its target.
        #[cfg(unix)]
        {
            let link = home.join(OFFICE_RUNTIME_DIR).join("bin/python");
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(
                home.join(OFFICE_RUNTIME_DIR).join("Scripts/python.exe"),
                &link,
            )
            .unwrap();
            write_receipt(&home, &valid_receipt("bin/python"));
            assert_eq!(
                office_python(&home),
                Some(std::path::absolute(&link).unwrap()),
                "the office path stays the venv entry point even when it links inside office"
            );
        }
    }

    #[test]
    fn a_missing_unreadable_or_corrupt_receipt_returns_none() {
        let (_fixture, home) = home_fixture();
        let python = home.join(OFFICE_RUNTIME_DIR).join("bin/python");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);

        assert_eq!(office_python(&home), None, "no receipt means no runtime");

        write_receipt(&home, "{not json");
        assert_eq!(office_python(&home), None, "corrupt JSON is refused");

        write_receipt(&home, "[]");
        assert_eq!(
            office_python(&home),
            None,
            "a non-object receipt is refused"
        );

        write_receipt(&home, "");
        assert_eq!(office_python(&home), None, "an empty receipt is refused");
    }

    #[test]
    fn an_unsupported_or_incomplete_schema_returns_none() {
        let (_fixture, home) = home_fixture();
        let python = home.join(OFFICE_RUNTIME_DIR).join("bin/python");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);

        for (label, text) in [
            (
                "schema version 2",
                receipt(serde_json::json!(2), Some("digest"), "bin/python"),
            ),
            (
                "schema version 0",
                receipt(serde_json::json!(0), Some("digest"), "bin/python"),
            ),
            (
                "string schema version",
                receipt(serde_json::json!("1"), Some("digest"), "bin/python"),
            ),
            (
                "missing schema version",
                serde_json::json!({
                    "manifestDigest": "digest",
                    "pythonRelPath": "bin/python",
                })
                .to_string(),
            ),
            (
                "missing manifest digest",
                receipt(serde_json::json!(1), None, "bin/python"),
            ),
            (
                "empty manifest digest",
                receipt(serde_json::json!(1), Some("  "), "bin/python"),
            ),
            (
                "missing python path",
                serde_json::json!({
                    "schemaVersion": 1,
                    "manifestDigest": "digest",
                })
                .to_string(),
            ),
        ] {
            write_receipt(&home, &text);
            assert_eq!(office_python(&home), None, "{label} must fail closed");
        }
    }

    #[test]
    fn a_path_outside_the_office_root_is_refused() {
        let (_fixture, home) = home_fixture();
        let office = home.join(OFFICE_RUNTIME_DIR);

        // Real executable files inside and outside the runtime prove failures
        // come from the path check, not from a missing target.
        let inside = office.join("bin/python");
        std::fs::write(&inside, "#!/bin/sh\n").unwrap();
        executable(&inside);
        let outside = home.join("outside-python");
        std::fs::write(&outside, "#!/bin/sh\n").unwrap();
        executable(&outside);
        let sibling = home.join(".neha/runtime/runtime-python");
        std::fs::write(&sibling, "#!/bin/sh\n").unwrap();
        executable(&sibling);

        let absolute = outside.to_string_lossy().into_owned();
        let root_absolute = Path::new("/bin/sh").to_string_lossy().into_owned();
        for (label, path) in [
            ("parent traversal", "../outside-python"),
            ("parent inside office", "bin/../bin/python"),
            ("nested traversal", "../../runtime-python"),
            ("absolute outside", absolute.as_str()),
            ("absolute root", root_absolute.as_str()),
            ("empty", ""),
            ("current directory", "."),
            ("dot component", "./bin/python"),
            ("inner dot component", "bin/./python"),
            ("trailing parent", "bin/.."),
            ("windows traversal", r"..\..\outside-python"),
            ("windows prefix", r"C:\Windows\System32\python.exe"),
        ] {
            write_receipt(&home, &valid_receipt(path));
            assert_eq!(office_python(&home), None, "{label} must fail closed");
        }
    }

    #[test]
    fn a_posix_uv_venv_symlink_into_managed_python_is_the_only_outside_office_exception() {
        let (_fixture, home) = home_fixture();
        let office = home.join(OFFICE_RUNTIME_DIR);
        let base_python = home
            .join(RUNTIME_DIR)
            .join(super::MANAGED_PYTHON_DIR)
            .join("cpython-3.12-linux-x86_64-gnu/bin/python3.12");
        std::fs::create_dir_all(base_python.parent().unwrap()).unwrap();
        std::fs::write(&base_python, "#!/bin/sh\n").unwrap();
        executable(&base_python);

        let link = office.join("bin/python");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&base_python, &link).unwrap();
            write_receipt(&home, &valid_receipt("bin/python"));
            assert_eq!(
                office_python(&home),
                Some(std::path::absolute(&link).unwrap()),
                "a standard POSIX uv venv interpreter link points into runtime/python but keeps the venv entry path"
            );
        }
        #[cfg(not(unix))]
        {
            let _ = link;
            assert_eq!(office_python(&home), None, "no receipt was written");
        }

        // The same symlink is refused when the managed Python directory
        // itself resolves outside the runtime.
        #[cfg(unix)]
        {
            let outside_python = home.join("outside-managed-python");
            std::fs::create_dir_all(outside_python.join("cpython/bin")).unwrap();
            let escaped = outside_python.join("cpython/bin/python3.12");
            std::fs::write(&escaped, "#!/bin/sh\n").unwrap();
            executable(&escaped);
            let other_home = free_home(&home);
            std::fs::create_dir_all(other_home.join(RUNTIME_DIR).join("office/bin")).unwrap();
            std::os::unix::fs::symlink(
                &outside_python,
                other_home.join(RUNTIME_DIR).join("python"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                &escaped,
                other_home.join(OFFICE_RUNTIME_DIR).join("bin/python"),
            )
            .unwrap();
            write_receipt(&other_home, &valid_receipt("bin/python"));
            assert_eq!(
                office_python(&other_home),
                None,
                "runtime/python resolving outside the runtime is refused"
            );
        }
    }

    #[test]
    fn a_symlink_escaping_the_managed_runtime_is_refused() {
        let (_fixture, home) = home_fixture();
        let office = home.join(OFFICE_RUNTIME_DIR);
        let outside = home.join("outside-python");
        std::fs::write(&outside, "#!/bin/sh\n").unwrap();
        executable(&outside);

        #[cfg(unix)]
        {
            let link = office.join("bin/python");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            write_receipt(&home, &valid_receipt("bin/python"));
            assert_eq!(
                office_python(&home),
                None,
                "a symlink that resolves outside the managed runtime is refused"
            );

            // A target elsewhere under `runtime/` is not the office venv or
            // the managed Python installation directory.
            let runtime_bin = home.join(RUNTIME_DIR).join("bin/uv");
            std::fs::create_dir_all(runtime_bin.parent().unwrap()).unwrap();
            std::fs::write(&runtime_bin, "#!/bin/sh\n").unwrap();
            executable(&runtime_bin);
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&runtime_bin, &link).unwrap();
            assert_eq!(
                office_python(&home),
                None,
                "a symlink to runtime/bin is refused"
            );
            let runtime_sibling = home.join(RUNTIME_DIR).join("elsewhere/python");
            std::fs::create_dir_all(runtime_sibling.parent().unwrap()).unwrap();
            std::fs::write(&runtime_sibling, "#!/bin/sh\n").unwrap();
            executable(&runtime_sibling);
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&runtime_sibling, &link).unwrap();
            assert_eq!(
                office_python(&home),
                None,
                "a symlink to another runtime directory is refused"
            );

            // A symlink to a non-executable or a directory is refused even
            // inside the managed runtime.
            let py_dir = home.join(RUNTIME_DIR).join("python/cpython/bin");
            std::fs::create_dir_all(&py_dir).unwrap();
            let plain = py_dir.join("plain");
            std::fs::write(&plain, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&plain, &link).unwrap();
            assert_eq!(
                office_python(&home),
                None,
                "a managed file without execute bits is refused"
            );
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&py_dir, &link).unwrap();
            assert_eq!(
                office_python(&home),
                None,
                "a symlink to a directory is refused"
            );

            // A symlinked office directory pointing outside the machine home
            // is refused as well.
            let escaped_home = home.join("escaped");
            std::fs::create_dir_all(&escaped_home).unwrap();
            std::fs::create_dir_all(escaped_home.join("bin")).unwrap();
            let escaped_python = escaped_home.join("bin/python");
            std::fs::write(&escaped_python, "#!/bin/sh\n").unwrap();
            executable(&escaped_python);
            let other_home = free_home(&home);
            std::fs::create_dir_all(other_home.join(".neha/runtime")).unwrap();
            std::os::unix::fs::symlink(&escaped_home, other_home.join(OFFICE_RUNTIME_DIR)).unwrap();
            write_receipt(&other_home, &valid_receipt("bin/python"));
            assert_eq!(
                office_python(&other_home),
                None,
                "an office directory that resolves outside the machine home is refused"
            );
        }

        assert_eq!(
            office_python(&home),
            None,
            "a receipt naming a missing target is refused"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_root_symlinks_are_refused() {
        let fixture = tempfile::tempdir().unwrap();

        // runtime/office itself must be a real directory, not a link to
        // another directory under the runtime.
        let home = fixture.path().join("office-link-home");
        let runtime = home.join(RUNTIME_DIR);
        let elsewhere = runtime.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("bin")).unwrap();
        let python = elsewhere.join("bin/python");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);
        std::fs::write(elsewhere.join(RECEIPT_FILE), valid_receipt("bin/python")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, runtime.join("office")).unwrap();
        assert_eq!(
            office_python(&home),
            None,
            "a runtime/office symlink is refused"
        );

        // runtime itself must be a real directory too.
        let home = fixture.path().join("runtime-link-home");
        let actual = home.join("actual-runtime");
        std::fs::create_dir_all(actual.join("office/bin")).unwrap();
        let python = actual.join("office/bin/python");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);
        std::fs::write(
            actual.join("office").join(RECEIPT_FILE),
            valid_receipt("bin/python"),
        )
        .unwrap();
        std::fs::create_dir_all(home.join(".neha")).unwrap();
        std::os::unix::fs::symlink(&actual, home.join(RUNTIME_DIR)).unwrap();
        assert_eq!(
            office_python(&home),
            None,
            "a runtime root symlink is refused"
        );

        // runtime/python itself must be a real directory; a linked managed
        // Python root cannot smuggle the interpreter into another directory.
        let home = fixture.path().join("python-link-home");
        let runtime = home.join(RUNTIME_DIR);
        let elsewhere = runtime.join("elsewhere-python/cpython/bin");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let python = elsewhere.join("python3.12");
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        executable(&python);
        std::fs::create_dir_all(runtime.join("office/bin")).unwrap();
        std::os::unix::fs::symlink(
            runtime.join("elsewhere-python"),
            runtime.join(MANAGED_PYTHON_DIR),
        )
        .unwrap();
        std::os::unix::fs::symlink(&python, runtime.join("office/bin/python")).unwrap();
        std::fs::write(
            runtime.join("office").join(RECEIPT_FILE),
            valid_receipt("bin/python"),
        )
        .unwrap();
        assert_eq!(
            office_python(&home),
            None,
            "a runtime/python symlink is refused"
        );
    }

    fn free_home(home: &Path) -> PathBuf {
        let sibling = home.parent().unwrap().join("other-home");
        let _ = std::fs::remove_dir_all(&sibling);
        sibling
    }

    #[test]
    fn a_missing_or_non_executable_target_returns_none() {
        let (_fixture, home) = home_fixture();
        let office = home.join(OFFICE_RUNTIME_DIR);

        // No file at all.
        write_receipt(&home, &valid_receipt("bin/python"));
        assert_eq!(
            office_python(&home),
            None,
            "a missing interpreter is refused"
        );

        // A directory is not an interpreter.
        std::fs::create_dir_all(office.join("bin/python")).unwrap();
        write_receipt(&home, &valid_receipt("bin/python"));
        assert_eq!(office_python(&home), None, "a directory is refused");

        // A file without execute bits is refused on Unix and accepted on
        // Windows, where a file's existence is the whole check.
        let file = office.join("bin/interpreter");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        write_receipt(&home, &valid_receipt("bin/interpreter"));
        #[cfg(unix)]
        {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                office_python(&home),
                None,
                "a non-executable file is refused on Unix"
            );
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                office_python(&home),
                Some(std::path::absolute(&file).unwrap())
            );
        }
        #[cfg(windows)]
        assert_eq!(
            office_python(&home),
            Some(std::path::absolute(&file).unwrap())
        );
    }
}
