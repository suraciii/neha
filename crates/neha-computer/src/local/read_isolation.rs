//! Which places a Local Computer lets a Bot read, and which it always refuses.
//!
//! A granted Local Computer no longer reads the whole machine. It reads the
//! system's runtime directories, a selected set of pure toolchain directories,
//! its own Workspace, and the folders its owner granted; the machine user's
//! home is not readable by default. This module owns that vocabulary so the
//! file tools and the platform sandboxes share one list.
//!
//! Two path sets are deliberately separate from the Computer's own
//! configuration roots (`system_hidden`):
//!
//! - [`ReadIsolation::protected`] are user-sensitive directories such as
//!   `~/.ssh`, cloud credentials, keyrings, and browser profiles. They are
//!   refused even inside a granted folder, never created, never probed with a
//!   marker, and never given an access-control entry.
//! - [`ReadIsolation::toolchain`] are the pure read-only runtime directories a
//!   developer's tools live in, chosen to exclude credential files.
//!
//! The lists are observed from the machine user's home, so a directory that
//! does not exist yet is still refused when it appears later: a protection
//! that depended on creation time would be one the Bot could undo by deleting
//! the directory.

use std::path::{Path, PathBuf};

/// The machine user's home directory, from the environment the daemon runs in.
///
/// A Local Computer always runs as the machine user; a machine whose environment
/// names no home cannot tell which directories are private, so it cannot serve
/// a granted Bot safely.
pub fn machine_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                Some(PathBuf::from(drive).join(path))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }
}

/// The read reach of one granted Local Computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadIsolation {
    /// Whether a read allowlist applies at all.
    ///
    /// A runtime built without one (`none`) keeps the older machine-wide read
    /// reach its unit tests exercise; every daemon sets one before it serves.
    enabled: bool,
    /// The machine user's home, which a granted Bot does not read.
    home: Option<PathBuf>,
    /// System runtime directories that are readable read-only.
    system: Vec<PathBuf>,
    /// Pure toolchain directories that are readable read-only.
    toolchain: Vec<PathBuf>,
    /// User-sensitive paths refused even inside a granted folder.
    protected: Vec<PathBuf>,
}

impl ReadIsolation {
    /// The isolation for a machine user's home.
    ///
    /// Only directories that exist are recorded, and they are resolved so a
    /// symlinked home or system directory names the directory the kernel will
    /// open. Protected entries that do not exist are kept lexically: they take
    /// effect when they appear.
    #[must_use]
    pub fn for_home(home: &Path) -> Self {
        let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        // A protected store may itself be a symlink (a dotfile manager or a
        // keychain in another volume). Keep the path it is named by and the
        // directory it resolves to, so both spellings stay refused.
        let mut protected = protected_paths(&home);
        protected.extend(protected.clone().into_iter().filter_map(|path| {
            std::fs::canonicalize(&path)
                .ok()
                .filter(|resolved| resolved != &path)
        }));
        let system = existing(system_read_roots());
        let mut toolchain = existing_toolchain(toolchain_read_roots(&home), &home, &protected);
        let symlinked = symlink_toolchain_roots(&home, &system, &toolchain, &protected);
        for root in symlinked {
            if !toolchain
                .iter()
                .any(|existing| super::fs::path_within(&root, existing))
            {
                toolchain.push(root);
            }
        }
        Self {
            enabled: true,
            home: Some(home),
            system,
            toolchain,
            protected,
        }
    }

    /// The isolation this process's machine user needs.
    ///
    /// `None` when the environment names no home: the caller refuses to serve
    /// rather than guess.
    #[must_use]
    pub fn detect() -> Option<Self> {
        machine_home().map(|home| Self::for_home(&home))
    }

    /// No read allowlist, for a managed workspace or a test that does not
    /// exercise the machine rules.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// The machine user's home, which a granted Bot does not read.
    #[must_use]
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// The system directories a granted Bot reads.
    #[must_use]
    pub fn system(&self) -> &[PathBuf] {
        &self.system
    }

    /// The pure toolchain directories a granted Bot reads.
    #[must_use]
    pub fn toolchain(&self) -> &[PathBuf] {
        &self.toolchain
    }

    /// The user-sensitive paths refused even inside a granted folder.
    #[must_use]
    pub fn protected(&self) -> &[PathBuf] {
        &self.protected
    }

    /// Whether a read allowlist applies.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Whether a resolved path lies in the read-only environment a granted Bot
    /// may read without a grant.
    #[must_use]
    pub fn allows_ambient_read(&self, path: &Path) -> bool {
        if self.refuses(path) {
            return false;
        }
        self.system
            .iter()
            .chain(&self.toolchain)
            .any(|root| super::fs::path_within(path, root))
    }

    /// Whether a path is one of the user-sensitive paths a Bot never reads.
    ///
    /// The comparison is by path, so it also covers a directory that does not
    /// exist yet and one that is created after the Computer started.
    #[must_use]
    pub fn refuses(&self, path: &Path) -> bool {
        self.protected
            .iter()
            .any(|root| super::fs::path_within(path, root))
    }
}

/// The system runtime directories every granted shell may read.
///
/// The list matches what the platform sandboxes mount read-only for a Hosted or
/// granted Computer, so the file tools and the shell agree on the machine's
/// runtime environment.
fn system_read_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    let names = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ];
    #[cfg(windows)]
    {
        names
            .iter()
            .filter_map(|name| std::env::var_os(name))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(target_os = "macos")]
    let roots = [
        "/System",
        "/Library",
        "/Applications",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/private/etc",
        "/private/var/db",
        "/opt",
        "/nix",
    ];
    #[cfg(not(any(windows, target_os = "macos")))]
    let roots = [
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/nix",
    ];
    #[cfg(not(windows))]
    {
        roots.iter().map(PathBuf::from).collect()
    }
}

/// The home-relative paths a granted shell refuses, even below a grant.
///
/// These are the credential stores and browser profiles a prompt injection
/// would want: keys, cloud tokens, password managers, and session cookies. A
/// platform names only the paths it has.
#[must_use]
pub fn protected_paths(home: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".cargo\\credentials",
        ".cargo\\credentials.toml",
        ".codex\\auth.json",
        ".pi\\agent\\auth.json",
        ".claude\\.credentials.json",
        "AppData\\Local\\Microsoft\\Credentials",
        "AppData\\Local\\Microsoft\\Crypto",
        "AppData\\Local\\Microsoft\\Protect",
        "AppData\\Local\\Microsoft\\Vault",
        "AppData\\Roaming\\Microsoft\\Credentials",
        "AppData\\Roaming\\Microsoft\\Crypto",
        "AppData\\Roaming\\Microsoft\\Protect",
        "AppData\\Roaming\\gh",
        "AppData\\Roaming\\gcloud",
        "AppData\\Local\\Google\\Chrome\\User Data",
        "AppData\\Local\\Chromium\\User Data",
        "AppData\\Local\\BraveSoftware\\Brave-Browser\\User Data",
        "AppData\\Local\\Microsoft\\Edge\\User Data",
        "AppData\\Local\\Mozilla\\Firefox",
        "AppData\\Roaming\\Mozilla\\Firefox",
        "AppData\\Roaming\\1Password",
        "AppData\\Local\\1Password",
    ];
    #[cfg(target_os = "macos")]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".config/gh",
        ".config/gcloud",
        ".azure",
        ".config/1Password",
        ".config/op",
        ".local/share/1Password",
        ".password-store",
        ".local/share/keyrings",
        ".cargo/credentials",
        ".cargo/credentials.toml",
        ".codex/auth.json",
        ".pi/agent/auth.json",
        ".claude/.credentials.json",
        ".config/google-chrome",
        ".config/chromium",
        ".config/BraveSoftware",
        ".config/microsoft-edge",
        ".mozilla",
        "Library/Keychains",
        "Library/Application Support/Google/Chrome",
        "Library/Application Support/Chromium",
        "Library/Application Support/BraveSoftware",
        "Library/Application Support/Microsoft Edge",
        "Library/Application Support/Arc",
        "Library/Application Support/Firefox",
        "Library/Application Support/1Password",
        "Library/Safari",
        "Library/Cookies",
    ];
    #[cfg(not(any(windows, target_os = "macos")))]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".config/gh",
        ".config/gcloud",
        ".azure",
        ".config/1Password",
        ".config/op",
        ".local/share/1Password",
        ".password-store",
        ".local/share/keyrings",
        ".cargo/credentials",
        ".cargo/credentials.toml",
        ".codex/auth.json",
        ".pi/agent/auth.json",
        ".claude/.credentials.json",
        ".config/google-chrome",
        ".config/chromium",
        ".config/BraveSoftware",
        ".config/microsoft-edge",
        ".config/Bitwarden",
        ".mozilla",
        "snap/firefox/common/.mozilla",
    ];
    names
        .iter()
        .map(|name| home.join(name.replace('\\', "/")))
        .collect()
}

/// Allowed home-relative `bin` directories whose direct file symlinks may
/// point to a managed tool runtime elsewhere under `home`.
const TOOLCHAIN_BIN_ROOTS: &[&str] = &[
    ".local/bin",
    ".cargo/bin",
    ".pi/agent/bin",
    ".bun/bin",
    ".deno/bin",
    "go/bin",
];

/// The pure read-only toolchain directories a developer's shells run from.
///
/// Each entry names the directory that holds installed runtimes, not the
/// command that manages them: the crate registry, the cargo credentials, and
/// every other mixed-purpose directory stay outside the allowlist.
#[must_use]
pub fn toolchain_read_roots(home: &Path) -> Vec<PathBuf> {
    let names = [
        ".rustup/toolchains",
        ".cargo/bin",
        ".nvm/versions",
        ".pyenv/versions",
        ".local/bin",
        ".local/lib",
        ".local/share/uv",
        ".local/share/pnpm",
        "go/bin",
        ".asdf/installs",
        ".mise/installs",
        ".deno/bin",
        ".bun/bin",
        ".pi/agent/bin",
        ".pi/agent/install",
    ];
    names.iter().map(|name| home.join(name)).collect()
}

/// Keeps only the directories that exist in this environment.
fn existing(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for root in roots {
        let resolved = std::fs::canonicalize(&root).unwrap_or(root);
        if resolved.is_dir() && seen.insert(resolved.clone()) {
            kept.push(resolved);
        }
    }
    kept
}

/// Keeps only existing toolchain directories that do not resolve to `home`, an
/// ancestor of `home`, or any protected credential store.
fn existing_toolchain(
    roots: impl IntoIterator<Item = PathBuf>,
    home: &Path,
    protected: &[PathBuf],
) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for root in roots {
        let resolved = std::fs::canonicalize(&root).unwrap_or(root);
        if !resolved.is_dir() {
            continue;
        }
        if super::fs::path_within(home, &resolved)
            || protected.iter().any(|path| paths_overlap(&resolved, path))
        {
            continue;
        }
        if seen.insert(resolved.clone()) {
            kept.push(resolved);
        }
    }
    kept
}

/// Returns whether two paths are equal or one lies below the other.
fn paths_overlap(left: &Path, right: &Path) -> bool {
    super::fs::path_within(left, right) || super::fs::path_within(right, left)
}

/// Home-relative roots that symlinked tool binaries may never widen reads into.
///
/// Covers coding-agent state roots and user configuration/state directories in
/// addition to [`protected_paths`]. Pure tool subtrees such as `.pi/agent/bin`,
/// `.pi/agent/install`, `.cargo/bin`, and `.rustup/toolchains` are already
/// listed in [`toolchain_read_roots`] and never need symlink widening.
fn sensitive_symlink_roots(home: &Path) -> Vec<PathBuf> {
    let names = [
        ".codex",
        ".pi",
        ".claude",
        ".config",
        ".cache",
        ".local/state",
        ".cargo",
        ".rustup",
        ".neha",
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".azure",
        ".password-store",
        ".mozilla",
    ];
    let mut roots: Vec<PathBuf> = names.iter().map(|name| home.join(name)).collect();
    roots.extend(roots.clone().into_iter().filter_map(|path| {
        std::fs::canonicalize(&path)
            .ok()
            .filter(|resolved| resolved != &path)
    }));
    roots
}

/// Standard read-only runtime sibling directories below a symlinked tool's
/// `<pkg>` directory (beside `<pkg>/bin`) that remain safe to expose read-only.
const SYMLINK_RUNTIME_SIBLINGS: &[&str] = &[
    "lib",
    "lib64",
    "libexec",
    "share",
    "include",
    "node_modules",
];

/// Mixed-purpose home directories that must never be added as a derived
/// symlink root themselves, though a safe tool directory below them (such as
/// `.local/share/claude/versions`) may be.
fn container_symlink_roots(home: &Path) -> Vec<PathBuf> {
    let names = [
        ".local",
        ".local/share",
        "Library",
        "Library/Application Support",
        "AppData",
        "AppData/Local",
        "AppData/Roaming",
        "Documents",
        "Desktop",
        "Downloads",
        "Pictures",
        "Movies",
        "Music",
        "Public",
    ];
    let mut roots: Vec<PathBuf> = names.iter().map(|name| home.join(name)).collect();
    roots.extend(roots.clone().into_iter().filter_map(|path| {
        std::fs::canonicalize(&path)
            .ok()
            .filter(|resolved| resolved != &path)
    }));
    roots
}

/// Returns whether `dir` is unsafe as a symlink-derived read root.
fn is_blocked_symlink_dir(
    dir: &Path,
    home: &Path,
    protected: &[PathBuf],
    sensitive: &[PathBuf],
    containers: &[PathBuf],
) -> bool {
    if dir == home || !super::fs::path_within(dir, home) {
        return true;
    }
    if protected.iter().any(|root| paths_overlap(dir, root)) {
        return true;
    }
    if sensitive.iter().any(|root| paths_overlap(dir, root)) {
        return true;
    }
    containers
        .iter()
        .any(|container| super::fs::path_within(container, dir))
}

/// Discovers safe read roots for tool binaries symlinked directly inside the
/// allowed toolchain `bin` directories (e.g. `~/.local/bin/node ->
/// ~/.hermes/node/bin/node`).
///
/// Only direct symlinks to existing regular files strictly inside `home` are
/// considered, and any target or derived directory overlapping a protected or
/// sensitive root, a mixed-purpose container root, or `home` itself is
/// rejected. When a safe target's parent directory is named `bin` and its
/// parent package directory is also safe, `parent` (`<pkg>/bin`) plus any
/// existing safe standard read-only runtime sibling subdirectories (`lib`,
/// `lib64`, `libexec`, `share`, `include`, `node_modules`) under the package
/// directory are returned — never the package directory itself, so sibling
/// config or secret files stay unreadable.
fn symlink_toolchain_roots(
    home: &Path,
    system: &[PathBuf],
    toolchain: &[PathBuf],
    protected: &[PathBuf],
) -> Vec<PathBuf> {
    let sensitive = sensitive_symlink_roots(home);
    let containers = container_symlink_roots(home);
    let mut bin_dirs = Vec::new();
    for relative in TOOLCHAIN_BIN_ROOTS {
        let path = home.join(relative);
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        if toolchain.contains(&resolved) && !bin_dirs.contains(&resolved) {
            bin_dirs.push(resolved);
        }
    }

    let mut derived = Vec::new();
    for bin_dir in bin_dirs {
        let Ok(entries) = std::fs::read_dir(&bin_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_symlink() {
                continue;
            }
            let Ok(target) = std::fs::canonicalize(entry.path()) else {
                continue;
            };
            if !std::fs::metadata(&target).is_ok_and(|metadata| metadata.is_file()) {
                continue;
            }
            if target == home || !super::fs::path_within(&target, home) {
                continue;
            }
            if system
                .iter()
                .chain(toolchain)
                .any(|root| super::fs::path_within(&target, root))
            {
                continue;
            }
            if protected.iter().any(|root| paths_overlap(&target, root))
                || sensitive.iter().any(|root| paths_overlap(&target, root))
            {
                continue;
            }
            let Some(parent) = target.parent() else {
                continue;
            };
            if is_blocked_symlink_dir(parent, home, protected, &sensitive, &containers) {
                continue;
            }
            derived.push(parent.to_path_buf());
            if parent
                .file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new("bin"))
                && let Some(package) = parent.parent()
                && !is_blocked_symlink_dir(package, home, protected, &sensitive, &containers)
            {
                for name in SYMLINK_RUNTIME_SIBLINGS {
                    let sibling = package.join(name);
                    let Ok(resolved) = std::fs::canonicalize(&sibling) else {
                        continue;
                    };
                    if !resolved.is_dir() {
                        continue;
                    }
                    if is_blocked_symlink_dir(&sibling, home, protected, &sensitive, &containers)
                        || is_blocked_symlink_dir(
                            &resolved,
                            home,
                            protected,
                            &sensitive,
                            &containers,
                        )
                    {
                        continue;
                    }
                    if system
                        .iter()
                        .chain(toolchain)
                        .any(|root| super::fs::path_within(&resolved, root))
                    {
                        continue;
                    }
                    derived.push(resolved);
                }
            }
        }
    }

    derived.sort_by(|left, right| {
        left.components()
            .count()
            .cmp(&right.components().count())
            .then_with(|| left.cmp(right))
    });
    derived.dedup();
    derived
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        // `/var` is a symlink to `/private/var` on macOS: the tests judge the
        // paths the isolation resolves, so they use the canonical spelling.
        let home = std::fs::canonicalize(&home).unwrap();
        (fixture, home)
    }

    #[test]
    fn protected_paths_refuse_the_households_credentials() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        for name in [
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".gnupg/private-keys-v1.d",
        ] {
            assert!(
                isolation.refuses(&home.join(name)),
                "{name} is not protected"
            );
        }
        assert!(isolation.refuses(&home.join(".ssh/nested/deeper")));
    }

    #[test]
    fn protected_paths_apply_to_a_directory_that_does_not_exist_yet() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        let created_later = home.join(".ssh");
        assert!(!created_later.exists());
        assert!(isolation.refuses(&created_later.join("id_ed25519")));
    }

    #[test]
    fn home_itself_is_not_an_ambient_read_root() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        assert!(!isolation.allows_ambient_read(&home.join("notes.txt")));
        assert!(!isolation.refuses(&home.join("notes.txt")));
    }

    #[test]
    fn toolchain_roots_are_readable_and_exclude_their_credential_files() {
        let (_fixture, home) = fixture();
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.allows_ambient_read(&home.join(".cargo/bin/cargo")));
        // `~/.cargo` itself is not a toolchain root, so the registry and the
        // credentials beside `bin/` stay outside the allowlist.
        assert!(!isolation.allows_ambient_read(&home.join(".cargo/registry")));
        assert!(isolation.refuses(&home.join(".cargo/credentials.toml")));
    }

    #[test]
    fn a_missing_toolchain_root_grants_nothing() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        assert!(!isolation.allows_ambient_read(&home.join(".rustup/toolchains/stable/bin/rustc")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_protected_store_stays_refused_at_its_target() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let real = fixture.path().join("real-keys");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, home.join(".ssh")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.refuses(&real.join("id_ed25519")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_toolchain_root_is_resolved_before_it_is_allowed() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let real = fixture.path().join("real-toolchains");
        std::fs::create_dir_all(home.join(".rustup")).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, home.join(".rustup/toolchains")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.allows_ambient_read(&real.join("stable/bin/rustc")));
        assert!(!isolation.allows_ambient_read(&home.join(".rustup/registry")));
    }

    #[test]
    fn local_lib_and_pi_agent_runtime_roots_are_readable_without_exposing_agent_state() {
        let (_fixture, home) = fixture();
        for relative in [
            ".local/bin",
            ".local/lib/node_modules/@openai/codex/bin",
            ".pi/agent/bin",
            ".pi/agent/install/node_modules/pi",
            ".pi/agent/sessions",
            ".pi/agent/extensions",
            ".codex",
            ".claude",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        std::fs::write(
            home.join(".local/lib/node_modules/@openai/codex/bin/codex.js"),
            "#!/usr/bin/env node\n",
        )
        .unwrap();
        std::fs::write(home.join(".pi/agent/bin/pi"), "#!/bin/sh\n").unwrap();
        std::fs::write(
            home.join(".pi/agent/install/node_modules/pi/cli.js"),
            "console.log('pi');\n",
        )
        .unwrap();
        std::fs::write(home.join(".pi/agent/auth.json"), "{}").unwrap();
        std::fs::write(home.join(".pi/agent/settings.json"), "{}").unwrap();
        std::fs::write(home.join(".pi/agent/sessions/s1.json"), "{}").unwrap();
        std::fs::write(home.join(".pi/agent/extensions/ext.js"), "").unwrap();
        std::fs::write(home.join(".codex/auth.json"), "{}").unwrap();
        std::fs::write(home.join(".codex/config.toml"), "").unwrap();
        std::fs::write(home.join(".claude/.credentials.json"), "{}").unwrap();

        let isolation = ReadIsolation::for_home(&home);
        assert!(
            isolation.allows_ambient_read(
                &home.join(".local/lib/node_modules/@openai/codex/bin/codex.js")
            )
        );
        assert!(isolation.allows_ambient_read(&home.join(".pi/agent/bin/pi")));
        assert!(
            isolation.allows_ambient_read(&home.join(".pi/agent/install/node_modules/pi/cli.js"))
        );

        // Agent state and credentials stay outside ambient reads.
        for private in [
            ".pi/agent",
            ".pi/agent/auth.json",
            ".pi/agent/settings.json",
            ".pi/agent/sessions",
            ".pi/agent/sessions/s1.json",
            ".pi/agent/extensions",
            ".pi/agent/extensions/ext.js",
            ".codex",
            ".codex/auth.json",
            ".codex/config.toml",
            ".claude/.credentials.json",
        ] {
            assert!(
                !isolation.allows_ambient_read(&home.join(private)),
                "{private} must not be ambiently readable"
            );
        }
        for credential in [
            ".pi/agent/auth.json",
            ".codex/auth.json",
            ".claude/.credentials.json",
        ] {
            assert!(
                isolation.refuses(&home.join(credential)),
                "{credential} must be protected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_tool_runtimes_in_allowed_bin_dirs_are_readable_with_siblings() {
        use std::os::unix::fs::symlink;

        let (_fixture, home) = fixture();
        for relative in [
            ".local/bin",
            ".pi/agent/bin",
            ".hermes/node/bin",
            ".hermes/node/lib/node_modules/npm",
            ".local/share/claude/versions",
            ".local/share/keyrings",
            ".custom-runtime/bin",
            ".custom-runtime/share",
            "bin",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
        std::fs::write(
            home.join(".hermes/node/lib/node_modules/npm/index.js"),
            "module.exports = {};\n",
        )
        .unwrap();
        std::fs::write(home.join(".hermes/config.yaml"), "secret: true\n").unwrap();
        std::fs::write(home.join(".local/share/claude/versions/2.1.0"), "bin").unwrap();
        std::fs::write(home.join(".local/share/keyrings/default"), "secret").unwrap();
        std::fs::write(home.join(".custom-runtime/bin/tool"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join(".custom-runtime/share/data.txt"), "data").unwrap();
        std::fs::write(home.join("bin/mytool"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("secret.txt"), "private").unwrap();

        symlink(
            home.join(".hermes/node/bin/node"),
            home.join(".local/bin/node"),
        )
        .unwrap();
        symlink(
            home.join(".local/share/claude/versions/2.1.0"),
            home.join(".local/bin/claude"),
        )
        .unwrap();
        symlink(home.join("bin/mytool"), home.join(".local/bin/mytool")).unwrap();
        symlink(
            home.join(".custom-runtime/bin/tool"),
            home.join(".pi/agent/bin/tool"),
        )
        .unwrap();

        let isolation = ReadIsolation::for_home(&home);
        // Symlink to `<pkg>/bin/node` allows reading `<pkg>/bin` and standard
        // read-only sibling directories (like `lib/`), without exposing `<pkg>`
        // itself or the outer `.hermes/` directory.
        assert!(isolation.allows_ambient_read(&home.join(".hermes/node/bin/node")));
        assert!(
            isolation.allows_ambient_read(&home.join(".hermes/node/lib/node_modules/npm/index.js"))
        );
        assert!(!isolation.toolchain().contains(&home.join(".hermes/node")));
        assert!(!isolation.allows_ambient_read(&home.join(".hermes/config.yaml")));

        // Symlink to a non-`bin` parent under `.local/share/<tool>` allows that directory
        // without widening to `.local/share` or keyrings.
        assert!(isolation.allows_ambient_read(&home.join(".local/share/claude/versions/2.1.0")));
        assert!(!isolation.allows_ambient_read(&home.join(".local/share/keyrings/default")));
        assert!(isolation.refuses(&home.join(".local/share/keyrings/default")));

        // Symlink inside `.pi/agent/bin` also resolves its managed runtime package.
        assert!(isolation.allows_ambient_read(&home.join(".custom-runtime/bin/tool")));
        assert!(isolation.allows_ambient_read(&home.join(".custom-runtime/share/data.txt")));

        // Symlink to `~/bin/mytool` allows `~/bin`, never widening `bin`'s parent to `$HOME`.
        assert!(isolation.allows_ambient_read(&home.join("bin/mytool")));
        assert!(!isolation.allows_ambient_read(&home.join("secret.txt")));
        assert!(!isolation.toolchain().contains(&home));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_allowed_bin_never_widen_reads_into_sensitive_or_home_paths() {
        use std::os::unix::fs::symlink;

        let (fixture_dir, home) = fixture();
        let outside = fixture_dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "outside").unwrap();
        let outside = std::fs::canonicalize(&outside).unwrap();

        for relative in [
            ".local/bin",
            ".ssh",
            ".codex/bin",
            ".pi/agent/bin",
            ".pi/agent/sessions",
            ".pi/agent/extensions",
            ".claude",
            ".config/app/bin",
            ".unlinked-runtime",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        std::fs::write(home.join(".ssh/id_ed25519"), "key").unwrap();
        std::fs::write(home.join(".codex/auth.json"), "{}").unwrap();
        std::fs::write(home.join(".codex/bin/tool"), "x").unwrap();
        std::fs::write(home.join(".pi/agent/bin/pi"), "x").unwrap();
        std::fs::write(home.join(".pi/agent/auth.json"), "{}").unwrap();
        std::fs::write(home.join(".pi/agent/sessions/s1.json"), "{}").unwrap();
        std::fs::write(home.join(".pi/agent/extensions/ext.js"), "").unwrap();
        std::fs::write(home.join(".claude/.credentials.json"), "{}").unwrap();
        std::fs::write(home.join(".config/app/bin/tool"), "x").unwrap();
        std::fs::write(home.join("secret.txt"), "home secret").unwrap();
        std::fs::write(home.join(".unlinked-runtime/data.txt"), "dir target").unwrap();

        let links: &[(&str, PathBuf)] = &[
            ("evil", home.join(".ssh/id_ed25519")),
            ("leak-codex", home.join(".codex/auth.json")),
            ("leak-codex-bin", home.join(".codex/bin/tool")),
            ("leak-pi-auth", home.join(".pi/agent/auth.json")),
            ("leak-pi-session", home.join(".pi/agent/sessions/s1.json")),
            ("leak-pi-ext", home.join(".pi/agent/extensions/ext.js")),
            ("pi-self", home.join(".pi/agent/bin/pi")),
            ("leak-claude", home.join(".claude/.credentials.json")),
            ("leak-config", home.join(".config/app/bin/tool")),
            ("root", home.join("secret.txt")),
            ("dirlink", home.join(".unlinked-runtime")),
            ("outside", outside.join("secret.txt")),
        ];
        for (name, target) in links {
            symlink(target, home.join(".local/bin").join(name)).unwrap();
        }

        let isolation = ReadIsolation::for_home(&home);
        for blocked in [
            home.join(".ssh/id_ed25519"),
            home.join(".codex/auth.json"),
            home.join(".codex/bin/tool"),
            home.join(".pi/agent/auth.json"),
            home.join(".pi/agent/sessions/s1.json"),
            home.join(".pi/agent/extensions/ext.js"),
            home.join(".claude/.credentials.json"),
            home.join(".config/app/bin/tool"),
            home.join("secret.txt"),
            home.join(".unlinked-runtime/data.txt"),
            outside.join("secret.txt"),
        ] {
            assert!(
                !isolation.allows_ambient_read(&blocked),
                "{} must stay unreadable",
                blocked.display()
            );
        }
        for credential in [
            ".ssh/id_ed25519",
            ".codex/auth.json",
            ".pi/agent/auth.json",
            ".claude/.credentials.json",
        ] {
            assert!(
                isolation.refuses(&home.join(credential)),
                "{credential} must remain refused"
            );
        }
        // `.pi/agent/bin/pi` itself stays readable without widening to `.pi/agent`.
        assert!(isolation.allows_ambient_read(&home.join(".pi/agent/bin/pi")));
        assert!(!isolation.toolchain().contains(&home));
        assert!(!isolation.toolchain().contains(&home.join(".pi/agent")));
        assert!(!isolation.toolchain().contains(&home.join(".codex")));
        assert!(!isolation.toolchain().contains(&home.join(".ssh")));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_bin_exposes_runtime_siblings_without_exposing_package_config_or_env() {
        use std::os::unix::fs::symlink;

        let (_fixture, home) = fixture();
        for relative in [".local/bin", ".hermes/bin", ".hermes/lib"] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        std::fs::write(home.join(".hermes/bin/hermes"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join(".hermes/lib/mod.js"), "export {};\n").unwrap();
        std::fs::write(home.join(".hermes/config.yaml"), "api_key: secret\n").unwrap();
        std::fs::write(home.join(".hermes/.env"), "TOKEN=secret\n").unwrap();
        symlink(
            home.join(".hermes/bin/hermes"),
            home.join(".local/bin/hermes"),
        )
        .unwrap();

        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.allows_ambient_read(&home.join(".hermes/bin/hermes")));
        assert!(isolation.allows_ambient_read(&home.join(".hermes/lib/mod.js")));
        assert!(!isolation.allows_ambient_read(&home.join(".hermes/config.yaml")));
        assert!(!isolation.allows_ambient_read(&home.join(".hermes/.env")));
        assert!(!isolation.toolchain().contains(&home.join(".hermes")));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_into_personal_user_folders_never_expose_their_files() {
        use std::os::unix::fs::symlink;

        let (_fixture, home) = fixture();
        for relative in [
            ".local/bin",
            "Documents/bin",
            "Documents/share",
            "real-downloads",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        // Symlinked personal container inside `$HOME` must also be recognized
        // by its canonical target.
        symlink(home.join("real-downloads"), home.join("Downloads")).unwrap();

        std::fs::write(home.join("Documents/bin/tool"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("Documents/script.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("Documents/secret.txt"), "private").unwrap();
        std::fs::write(home.join("Documents/share/note.txt"), "private-share").unwrap();
        std::fs::write(home.join("real-downloads/script.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("real-downloads/secret.txt"), "private-dl").unwrap();

        symlink(
            home.join("Documents/bin/tool"),
            home.join(".local/bin/tool"),
        )
        .unwrap();
        symlink(
            home.join("Documents/script.sh"),
            home.join(".local/bin/doc"),
        )
        .unwrap();
        symlink(home.join("Downloads/script.sh"), home.join(".local/bin/dl")).unwrap();

        let isolation = ReadIsolation::for_home(&home);
        for blocked in [
            "Documents/secret.txt",
            "Documents/script.sh",
            "Documents/share/note.txt",
            "real-downloads/secret.txt",
            "real-downloads/script.sh",
        ] {
            assert!(
                !isolation.allows_ambient_read(&home.join(blocked)),
                "{blocked} must stay unreadable"
            );
        }
        assert!(!isolation.toolchain().contains(&home.join("Documents")));
        assert!(!isolation.toolchain().contains(&home.join("real-downloads")));
    }
}
